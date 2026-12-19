//! A small, panic-free HTML tokenizer and GitHub-flavoured tag classifier.
//!
//! This is deliberately *not* a general HTML parser. It understands just the
//! subset of tags GitHub allows in Markdown (`<details>`, `<summary>`, `<kbd>`,
//! `<sup>`, `<sub>`, `<br>`, alignment wrappers, headings, images, …) and
//! treats everything else as inert text. Malformed input (unclosed tags,
//! mismatched quotes, stray `<`) never panics and never drops content
//! silently: unknown tags are handed back as their raw source text.

use crate::doc::Align;

/// Maximum nesting depth for HTML content that is re-parsed as Markdown
/// (`<details>` inside `<details>` inside `<details>`).
pub const MAX_HTML_DEPTH: u8 = 3;

/// One decoded HTML attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attr<'a> {
    pub name: &'a str,
    pub value: &'a str,
}

/// The kind of one token produced by [`tokenize`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind<'a> {
    Open(&'a str),
    Close(&'a str),
    Text,
}

/// One token of an HTML fragment. `raw` is the exact source slice (tag
/// delimiters included); `start`/`end` are byte offsets into the input.
#[derive(Debug, Clone)]
pub struct Token<'a> {
    pub kind: TokenKind<'a>,
    pub raw: &'a str,
    pub start: usize,
    pub end: usize,
    pub attrs: Vec<Attr<'a>>,
    pub self_closing: bool,
}

impl<'a> Token<'a> {
    /// Value of `name` (case-insensitive), if the token carries it.
    pub fn attr(&self, name: &str) -> Option<&'a str> {
        self.attrs
            .iter()
            .find(|attr| attr.name.eq_ignore_ascii_case(name))
            .map(|attr| attr.value)
    }

    pub fn has_attr(&self, name: &str) -> bool {
        self.attrs
            .iter()
            .any(|attr| attr.name.eq_ignore_ascii_case(name))
    }
}

/// Tokenize an HTML fragment. Text between tags is returned as [`TokenKind::Text`]
/// tokens. Comments and declarations are skipped. An unterminated tag is kept
/// as text so it stays visible instead of eating the rest of the document.
pub fn tokenize(input: &str) -> Vec<Token<'_>> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let mut text_start = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if i > text_start {
            push_text(&mut tokens, input, text_start, i);
        }
        let rest = &input[i..];
        if rest.starts_with("<!--") {
            match input[i + 4..].find("-->") {
                Some(offset) => {
                    i = i + 4 + offset + 3;
                    text_start = i;
                }
                None => {
                    i = bytes.len();
                    text_start = i;
                }
            }
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            match input[i..].find('>') {
                Some(offset) => {
                    i = i + offset + 1;
                    text_start = i;
                }
                None => {
                    i = bytes.len();
                    text_start = i;
                }
            }
            continue;
        }

        // Find the closing `>` while respecting quoted attribute values.
        let mut j = i + 1;
        let mut quote: Option<u8> = None;
        while j < bytes.len() {
            let byte = bytes[j];
            match byte {
                b'"' | b'\'' if quote.is_none() => quote = Some(byte),
                _ if quote == Some(byte) => quote = None,
                b'>' if quote.is_none() => break,
                _ => {}
            }
            j += 1;
        }
        if j >= bytes.len() {
            // Unterminated tag: leave the remainder as text.
            push_text(&mut tokens, input, i, bytes.len());
            i = bytes.len();
            text_start = i;
            break;
        }

        let raw = &input[i..=j];
        let inner = &input[i + 1..j];
        let trimmed = inner.trim();
        let closing = trimmed.starts_with('/');
        let name_source = if closing {
            trimmed[1..].trim_start()
        } else {
            trimmed
        };
        let name_end = name_source
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(name_source.len());
        let name = &name_source[..name_end];
        if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
            // Things like `<3` are not tags; keep them visible.
            push_text(&mut tokens, input, i, j + 1);
            i = j + 1;
            text_start = i;
            continue;
        }
        let attrs_source = &name_source[name_end..];
        let (attrs, self_closing) = parse_attrs(attrs_source);
        let kind = if closing {
            TokenKind::Close(name)
        } else {
            TokenKind::Open(name)
        };
        tokens.push(Token {
            kind,
            raw,
            start: i,
            end: j + 1,
            attrs,
            self_closing,
        });
        i = j + 1;
        text_start = i;
    }
    if text_start < input.len() {
        push_text(&mut tokens, input, text_start, input.len());
    }
    tokens
}

fn push_text<'a>(tokens: &mut Vec<Token<'a>>, input: &'a str, start: usize, end: usize) {
    if start >= end {
        return;
    }
    tokens.push(Token {
        kind: TokenKind::Text,
        raw: &input[start..end],
        start,
        end,
        attrs: Vec::new(),
        self_closing: false,
    });
}

fn parse_attrs(source: &str) -> (Vec<Attr<'_>>, bool) {
    let bytes = source.as_bytes();
    let mut attrs = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if name_start == i {
            i += 1;
            continue;
        }
        let name = &source[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = "";
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let value_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                value = &source[value_start..i];
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                let value_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                value = &source[value_start..i];
            }
        }
        attrs.push(Attr { name, value });
    }
    let self_closing = source.trim_end().ends_with('/');
    (attrs, self_closing)
}

/// Tags whose contents must never be shown (scripts, styles, embedded
/// documents). GitHub strips them from rendered Markdown as well.
pub fn is_hidden_tag(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "script"
            | "style"
            | "iframe"
            | "object"
            | "embed"
            | "noscript"
            | "template"
            | "link"
            | "meta"
            | "base"
    )
}

/// HTML void elements (they never have a closing tag or content).
pub fn is_void_tag(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Inline tags mapped to renderer styles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineKind {
    Bold,
    Italic,
    Code,
    Strike,
    Kbd,
    Sup,
    Sub,
    Link,
}

/// Map an opening tag name to the inline style it represents.
pub fn inline_kind(name: &str) -> Option<InlineKind> {
    match name.to_ascii_lowercase().as_str() {
        "b" | "strong" => Some(InlineKind::Bold),
        "i" | "em" => Some(InlineKind::Italic),
        "code" | "tt" => Some(InlineKind::Code),
        "s" | "del" | "strike" => Some(InlineKind::Strike),
        "kbd" => Some(InlineKind::Kbd),
        "sup" => Some(InlineKind::Sup),
        "sub" => Some(InlineKind::Sub),
        "a" => Some(InlineKind::Link),
        _ => None,
    }
}

/// Start of a `<details>` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailsStart {
    /// `<details open>` was present.
    pub open: bool,
    /// Raw HTML between `<summary>` and `</summary>` (empty when absent).
    pub summary: String,
    /// Markdown/HTML content after the summary inside this same raw block.
    pub remainder: String,
    /// A matching `</details>` was found inside the same raw block.
    pub complete: bool,
    /// Content between the summary and `</details>` (or the raw block end).
    pub inner: String,
}

/// High-level classification of a raw HTML block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HtmlBlock {
    /// Script/style/iframe-like block: show nothing.
    Hidden,
    Details(DetailsStart),
    /// A stray `</details>`.
    DetailsClose,
    /// A complete `<h1>`…`<h6>` block.
    Heading {
        level: u8,
        inner: String,
    },
    /// A standalone `<hr>`.
    Rule,
    /// A wrapper (`div` / `center` / `p`) around Markdown content.
    Wrapper {
        align: Align,
        inner: String,
        complete: bool,
    },
    /// A stray closing alignment tag.
    AlignClose,
    /// Anything else; rendered as inert text.
    Raw,
}

/// Index of the closing tag that matches `tokens[open_index]`.
///
/// Counts tag depth, so nested `<details>` / `<div>` elements are not cut at
/// the first inner close tag. Self-closing and void elements have no content
/// and return their own index. Comments never appear as tokens (the tokenizer
/// skips them), so they cannot unbalance the scan.
pub fn matching_close(tokens: &[Token<'_>], open_index: usize) -> Option<usize> {
    let token = tokens.get(open_index)?;
    let TokenKind::Open(name) = token.kind else {
        return None;
    };
    if token.self_closing || is_void_tag(name) {
        return Some(open_index);
    }
    let mut depth = 0usize;
    for (index, candidate) in tokens.iter().enumerate().skip(open_index) {
        match candidate.kind {
            TokenKind::Open(other)
                if other.eq_ignore_ascii_case(name)
                    && !candidate.self_closing
                    && !is_void_tag(other) =>
            {
                depth += 1;
            }
            TokenKind::Close(other) if other.eq_ignore_ascii_case(name) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// Classify a raw HTML block into the subset the renderer can show.
pub fn classify_block(raw: &str) -> HtmlBlock {
    let tokens = tokenize(raw);
    let Some(first_index) = tokens
        .iter()
        .position(|token| !matches!(token.kind, TokenKind::Text) && !token.raw.trim().is_empty())
    else {
        return HtmlBlock::Raw;
    };
    let first = &tokens[first_index];

    if let TokenKind::Close(name) = first.kind {
        if name.eq_ignore_ascii_case("details") {
            return HtmlBlock::DetailsClose;
        }
        if is_align_tag(name) {
            return HtmlBlock::AlignClose;
        }
    }

    // `<details>` may be preceded by whitespace only; scan for its opening tag.
    if let Some(index) = tokens.iter().position(
        |token| matches!(token.kind, TokenKind::Open(name) if name.eq_ignore_ascii_case("details")),
    ) {
        return HtmlBlock::Details(details_start(raw, &tokens, index));
    }

    if let TokenKind::Open(name) = first.kind {
        if is_hidden_tag(name) {
            return HtmlBlock::Hidden;
        }
        if name.eq_ignore_ascii_case("hr") {
            return HtmlBlock::Rule;
        }
        if let Some(level) = heading_level(name) {
            if let Some(close_index) = matching_close(&tokens, first_index) {
                let close = &tokens[close_index];
                if close.start >= first.end {
                    return HtmlBlock::Heading {
                        level,
                        inner: raw[first.end..close.start].to_owned(),
                    };
                }
            }
        }
        if name.eq_ignore_ascii_case("center")
            || name.eq_ignore_ascii_case("div")
            || name.eq_ignore_ascii_case("p")
        {
            let align = align_of(name, first);
            let close_index = matching_close(&tokens, first_index);
            return HtmlBlock::Wrapper {
                align,
                inner: match close_index {
                    Some(index) if tokens[index].start >= first.end => {
                        raw[first.end..tokens[index].start].to_owned()
                    }
                    _ => raw[first.end..].to_owned(),
                },
                complete: close_index.is_some(),
            };
        }
    }

    HtmlBlock::Raw
}

fn details_start(raw: &str, tokens: &[Token<'_>], details_index: usize) -> DetailsStart {
    let details = &tokens[details_index];
    let open = details.has_attr("open");
    let close_index = matching_close(tokens, details_index);
    let content_end = close_index.map_or(raw.len(), |index| tokens[index].start.max(details.end));
    // `<summary>` must follow the opening `<details>` tag (and start before the
    // matching close tag, so a summary from a following block is never used).
    let summary_index = tokens.iter().enumerate().position(|(index, token)| {
        index > details_index
            && token.start >= details.end
            && token.start < content_end
            && matches!(token.kind, TokenKind::Open(name) if name.eq_ignore_ascii_case("summary"))
    });
    let summary_close = summary_index.and_then(|index| {
        let close_index = matching_close(tokens, index)?;
        let close = &tokens[close_index];
        (close.start >= tokens[index].end && close.start <= content_end).then_some(close_index)
    });

    let (summary, content_start) = match summary_index {
        Some(index) => {
            let open = &tokens[index];
            let end = summary_close.map_or(content_end, |close| tokens[close].start);
            let summary = raw
                .get(open.end..end.max(open.end))
                .unwrap_or("")
                .to_owned();
            (
                summary,
                summary_close.map_or(open.end, |close| tokens[close].end),
            )
        }
        None => (String::new(), details.end),
    };
    let content_start = content_start.min(content_end);
    let inner = raw.get(content_start..content_end).unwrap_or("").to_owned();
    DetailsStart {
        open,
        summary,
        remainder: inner.clone(),
        complete: close_index.is_some(),
        inner,
    }
}

/// Alignment encoded on a `p` / `div` / `center` tag.
pub fn align_of(name: &str, token: &Token<'_>) -> Align {
    if name.eq_ignore_ascii_case("center") {
        return Align::Center;
    }
    match token.attr("align").map(str::trim) {
        Some(value) if value.eq_ignore_ascii_case("center") => Align::Center,
        Some(value) if value.eq_ignore_ascii_case("right") => Align::Right,
        Some(value) if value.eq_ignore_ascii_case("left") => Align::Left,
        _ => Align::None,
    }
}

fn is_align_tag(name: &str) -> bool {
    name.eq_ignore_ascii_case("div")
        || name.eq_ignore_ascii_case("center")
        || name.eq_ignore_ascii_case("p")
}

fn heading_level(name: &str) -> Option<u8> {
    let lower = name.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    if bytes.len() == 2 && bytes[0] == b'h' && (b'1'..=b'6').contains(&bytes[1]) {
        Some(bytes[1] - b'0')
    } else {
        None
    }
}

/// Decode the handful of HTML entities that commonly appear in attributes and
/// inline text. Unknown entities are kept verbatim.
pub fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            // Entity names are short (`amp`, `#x1F600`, …). Bounding the scan
            // keeps a document full of bare `&` characters linear instead of
            // O(N²) (each `&` would otherwise search to the end of the file).
            const MAX_ENTITY_BYTES: usize = 16;
            let limit = (i + 1 + MAX_ENTITY_BYTES).min(bytes.len());
            let end = bytes[i + 1..limit]
                .iter()
                .position(|&byte| byte == b';')
                .map(|offset| i + 1 + offset);
            if let Some(end) = end {
                let entity = &text[i + 1..end];
                let replacement = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some('\u{00a0}'),
                    "hellip" => Some('\u{2026}'),
                    "mdash" => Some('\u{2014}'),
                    "ndash" => Some('\u{2013}'),
                    "copy" => Some('\u{00a9}'),
                    _ => entity
                        .strip_prefix('#')
                        .and_then(|number| {
                            if let Some(hex) = number.strip_prefix(['x', 'X']) {
                                u32::from_str_radix(hex, 16).ok()
                            } else {
                                number.parse::<u32>().ok()
                            }
                        })
                        .and_then(char::from_u32),
                };
                if let Some(ch) = replacement {
                    out.push(ch);
                    i = end + 1;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap_or('\u{fffd}');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Whether a raw block consists only of hidden tags (scripts etc.).
pub fn is_hidden_block(raw: &str) -> bool {
    matches!(classify_block(raw), HtmlBlock::Hidden)
}

/// Visible text that follows the hidden content of a script/style-like raw
/// block (`<script>x</script>y` → `"y"`).
///
/// Returns `None` when the block has no hidden element, or when a non-void
/// hidden element is never closed (its content runs to the end of the block and
/// stays hidden).
pub fn hidden_block_remainder(raw: &str) -> Option<String> {
    let tokens = tokenize(raw);
    let mut index = 0usize;
    let mut hidden_until = 0usize;
    while index < tokens.len() {
        let token = &tokens[index];
        match token.kind {
            TokenKind::Text => index += 1,
            TokenKind::Open(name) if is_hidden_tag(name) => {
                if token.self_closing || is_void_tag(name) {
                    // No content of its own; only the tag itself is hidden.
                    hidden_until = token.end;
                    index += 1;
                    continue;
                }
                let close = tokens[index + 1..].iter().position(|token| {
                    matches!(token.kind, TokenKind::Close(close) if close.eq_ignore_ascii_case(name))
                });
                let offset = close?;
                hidden_until = tokens[index + 1 + offset].end;
                index += offset + 2;
            }
            TokenKind::Open(_) | TokenKind::Close(_) => break,
        }
    }
    let rest = raw.get(hidden_until..).unwrap_or("").trim();
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// Parse a length attribute (`"120"`, `"120px"`, `"50%"`). Percentages are
/// not resolved here (no containing block is known), so they return `None`.
pub fn parse_length(value: &str) -> Option<f32> {
    let value = value.trim();
    let number = value
        .strip_suffix("px")
        .or_else(|| value.strip_suffix("PX"))
        .unwrap_or(value);
    if number.ends_with('%') {
        return None;
    }
    number
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_tags_text_and_attributes_without_panicking() {
        let tokens = tokenize(r#"<details open class="x"><summary>a &amp; b</summary>hi"#);
        assert!(matches!(
            tokens[0].kind,
            TokenKind::Open(name) if name == "details"
        ));
        assert!(tokens[0].has_attr("open"));
        assert_eq!(tokens[0].attr("class"), Some("x"));
        assert!(
            tokens
                .iter()
                .any(|token| matches!(token.kind, TokenKind::Text) && token.raw.contains("hi"))
        );
        assert_eq!(
            decode_entities("a &amp; b &#65; &bogus;"),
            "a & b A &bogus;"
        );
    }

    #[test]
    fn unclosed_and_malformed_tags_become_visible_text() {
        let tokens = tokenize("a <b unclosed");
        // The whole unterminated tag is text, so nothing is lost.
        let text: String = tokens
            .iter()
            .filter(|token| matches!(token.kind, TokenKind::Text))
            .map(|token| token.raw)
            .collect();
        assert_eq!(text, "a <b unclosed");

        let tokens = tokenize("<3 x > y");
        let text: String = tokens
            .iter()
            .filter(|token| matches!(token.kind, TokenKind::Text))
            .map(|token| token.raw)
            .collect();
        assert!(text.contains("<3"));
    }

    #[test]
    fn details_start_reads_open_summary_and_inner_markdown() {
        let raw = "<details>\n<summary>Click me</summary>\n\n**body**\n</details>\n";
        let HtmlBlock::Details(start) = classify_block(raw) else {
            panic!("expected details");
        };
        assert!(!start.open);
        assert_eq!(start.summary.trim(), "Click me");
        assert!(start.complete);
        assert!(start.inner.contains("**body**"));

        let raw = "<details open><summary>x</summary>incomplete";
        let HtmlBlock::Details(start) = classify_block(raw) else {
            panic!("expected details");
        };
        assert!(start.open);
        assert!(!start.complete);
        assert_eq!(start.remainder, "incomplete");
    }

    #[test]
    fn details_without_summary_and_nested_details_are_safe() {
        let HtmlBlock::Details(start) = classify_block("<details>plain</details>") else {
            panic!("expected details");
        };
        assert_eq!(start.summary, "");
        assert_eq!(start.inner, "plain");

        let raw = "<details><summary>outer</summary><details><summary>inner</summary>x</details></details>";
        let HtmlBlock::Details(start) = classify_block(raw) else {
            panic!("expected details");
        };
        assert!(start.inner.contains("<details>"));
    }

    #[test]
    fn classifies_known_block_tags() {
        assert!(matches!(
            classify_block("<script>x</script>"),
            HtmlBlock::Hidden
        ));
        assert!(matches!(
            classify_block("<iframe src=x></iframe>"),
            HtmlBlock::Hidden
        ));
        assert!(matches!(classify_block("<hr>"), HtmlBlock::Rule));
        assert!(matches!(
            classify_block("</details>"),
            HtmlBlock::DetailsClose
        ));
        assert!(matches!(classify_block("</center>"), HtmlBlock::AlignClose));
        match classify_block("<h3>Title</h3>") {
            HtmlBlock::Heading { level, inner } => {
                assert_eq!(level, 3);
                assert_eq!(inner, "Title");
            }
            other => panic!("expected heading, got {other:?}"),
        }
        match classify_block(r#"<p align="center">hello</p>"#) {
            HtmlBlock::Wrapper {
                align,
                inner,
                complete,
            } => {
                assert_eq!(align, Align::Center);
                assert_eq!(inner, "hello");
                assert!(complete);
            }
            other => panic!("expected wrapper, got {other:?}"),
        }
        match classify_block("<div align=right>") {
            HtmlBlock::Wrapper {
                align, complete, ..
            } => {
                assert_eq!(align, Align::Right);
                assert!(!complete);
            }
            other => panic!("expected wrapper, got {other:?}"),
        }
        match classify_block("<center>") {
            HtmlBlock::Wrapper { align, .. } => assert_eq!(align, Align::Center),
            other => panic!("expected wrapper, got {other:?}"),
        }
        assert!(matches!(classify_block("<unknown-box>x"), HtmlBlock::Raw));
    }

    #[test]
    fn nested_blocks_match_the_outer_close_tag() {
        // `<div>` wrappers: the inner `</div>` must not cut the outer block.
        match classify_block("<div><div>inner</div>tail</div>") {
            HtmlBlock::Wrapper {
                inner, complete, ..
            } => {
                assert!(complete);
                assert!(inner.contains("inner"), "inner lost: {inner:?}");
                assert!(inner.contains("tail"), "tail lost: {inner:?}");
            }
            other => panic!("expected wrapper, got {other:?}"),
        }

        // Nested `<details>`: content after the inner close tag stays inside.
        let raw = "<details><summary>outer</summary><details><summary>inner</summary>in</details>tail</details>";
        let HtmlBlock::Details(start) = classify_block(raw) else {
            panic!("expected details");
        };
        assert!(start.complete);
        assert_eq!(start.summary, "outer");
        assert!(start.inner.contains("tail"), "tail lost: {:?}", start.inner);
        assert!(
            start.inner.contains("<details>"),
            "nested details lost: {:?}",
            start.inner
        );

        // A `<summary>` from a later block must not be attached to this one.
        let raw = "<details><summary>first</summary>body</details>\n<details><summary>second</summary>x</details>";
        let HtmlBlock::Details(start) = classify_block(raw) else {
            panic!("expected details");
        };
        assert_eq!(start.summary, "first");
        assert!(start.inner.contains("body"));
        assert!(!start.inner.contains("second"));
    }

    #[test]
    fn entities_scan_is_bounded() {
        // A very long run of bare `&` characters must stay linear (the `;`
        // search is capped) and unchanged.
        let text = "&".repeat(10_000);
        assert_eq!(decode_entities(&text), text);
        assert_eq!(decode_entities("&amp;&#x41;&bogus;"), "&A&bogus;");
    }

    #[test]
    fn hidden_block_remainder_keeps_text_after_the_close_tag() {
        assert_eq!(
            hidden_block_remainder("<script>x</script>y").as_deref(),
            Some("y")
        );
        assert_eq!(hidden_block_remainder("<script>x</script>"), None);
        assert_eq!(
            hidden_block_remainder("<meta charset=\"utf-8\">\nvisible").as_deref(),
            Some("visible")
        );
        assert_eq!(hidden_block_remainder("<script>unclosed"), None);
        assert_eq!(
            hidden_block_remainder("<style>p{}</style><b>hi</b>").as_deref(),
            Some("<b>hi</b>")
        );
    }

    #[test]
    fn inline_tag_mapping_and_lengths() {
        assert_eq!(inline_kind("STRONG"), Some(InlineKind::Bold));
        assert_eq!(inline_kind("em"), Some(InlineKind::Italic));
        assert_eq!(inline_kind("kbd"), Some(InlineKind::Kbd));
        assert_eq!(inline_kind("sup"), Some(InlineKind::Sup));
        assert_eq!(inline_kind("sub"), Some(InlineKind::Sub));
        assert_eq!(inline_kind("del"), Some(InlineKind::Strike));
        assert_eq!(inline_kind("a"), Some(InlineKind::Link));
        assert_eq!(inline_kind("marquee"), None);
        assert_eq!(parse_length("120"), Some(120.0));
        assert_eq!(parse_length("120px"), Some(120.0));
        assert_eq!(parse_length("100%"), None);
        assert_eq!(parse_length("auto"), None);
    }
}
