//! Markdown block and inline HTML renderer with byte-budget and source-range tracking.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use qmdv_core::doc::{
    AlertKind, Align, Block, BlockKind, Document, Inline, ListItem, SourceSpan, SourceSpanMap,
};
use qmdv_core::lines::LineSource;
use qmdv_core::links::{LinkTarget, classify_link};
use qmdv_highlight::Highlighter;

use super::code::{
    CellAlignment, StyleRegistry, push_cell_aligned, push_highlighted_line, wants_cell_alignment,
};
use super::{
    CODE_BLOCK_TAIL_RESERVE, COPY_ICON_SVG, MAX_CODE_FENCE_LABEL_BYTES, MAX_RENDER_BLOCKS,
    MAX_RENDER_HTML_BYTES, MAX_RENDER_LINES, PageFeatures, clamp_label, decimal_digits,
    push_escaped, push_escaped_limited,
};

/// Maximum accepted length of a remote Markdown image URL (4 KiB).
const MAX_REMOTE_IMAGE_URL_BYTES: usize = 4096;

/// Origin served by `WebViewAssetLoader` on Android.
const ASSET_HOST: &str = "appassets.androidplatform.net";

/// Code fences (inside Markdown) larger than this are shown as plain escaped
/// text instead of being tokenised; the full-file limit is reused because the
/// resident highlight cost is the same.
const MAX_HIGHLIGHTED_CODE_BLOCK_BYTES: usize = qmdv_highlight::MAX_FULL_FILE_BYTES;

/// Cap on optional `<span>` wrappers emitted for plain text source-copy ranges.
const MAX_TEXT_SRC_SPANS: usize = 20_000;

/// Leave at least 1 MiB of the HTML budget free before adding optional text
/// source-copy wrapper spans so large documents never truncate early.
const SOURCE_ATTR_HEADROOM_BYTES: usize = 1024 * 1024;

/// Markup for a CommonMark soft line break.
///
/// A `<br>` is hidden by default (`data-breaks="0"`) and the adjacent span
/// supplies the ordinary space; flipping `data-breaks="1"` shows the break and
/// hides the space, so the "hard breaks" setting is an instant CSS toggle with
/// no page reload. Keep both tags adjacent: whitespace between them would
/// survive when the span is hidden and show up as an unwanted space.
const SOFT_BREAK_HTML: &str = "<br class=\"qmdv-sb\"><span class=\"qmdv-sb-sp\"> </span>";

pub(super) struct HtmlRenderer<'a> {
    highlighter: Highlighter,
    document: &'a Document,
    tab_width: usize,
    has_math: bool,
    has_mermaid: bool,
    has_code: bool,
    /// Blocks emitted so far (top-level and nested), capped by
    /// [`MAX_RENDER_BLOCKS`].
    rendered_blocks: usize,
    /// Set when the block cap or HTML byte cap stopped rendering early.
    pub(super) truncated: bool,
    /// Set when [`MAX_RENDER_HTML_BYTES`] stopped rendering early.
    pub(super) html_truncated: bool,
    /// Bytes already emitted into enclosing temporary buffers (list items).
    outer_bytes: usize,
    /// Interned highlight classes for this page (light + dark palettes).
    pub(super) styles: StyleRegistry,
    /// Page-wide count of emitted cell-width spans, capped by
    /// `MAX_CELL_ALIGN_SPANS` so huge Japanese code cannot explode the DOM.
    cell_spans_used: usize,
    /// Top-level block index -> footnote number (for `<li id="fn-N">`).
    footnote_blocks: HashMap<usize, usize>,
    /// Footnote number -> references emitted so far (keeps `fnref-N` ids unique).
    footnote_ref_counts: HashMap<usize, usize>,
    /// Active block's plain-text -> source-byte map while rendering its inlines.
    current_span_map: Option<&'a SourceSpanMap>,
    /// Current plain-text byte cursor inside `current_span_map`.
    inline_plain_pos: usize,
    /// Whether plain `Inline::Text` leaves should be wrapped in `<span data-src-*>`.
    wrap_text_src_spans: bool,
    /// Number of optional plain-text source wrapper spans emitted so far.
    text_src_spans_used: usize,
}

impl<'a> HtmlRenderer<'a> {
    pub(super) fn new(document: &'a Document, tab_width: usize) -> Self {
        Self {
            highlighter: Highlighter::global(),
            document,
            tab_width,
            has_math: false,
            has_mermaid: false,
            has_code: false,
            rendered_blocks: 0,
            truncated: false,
            html_truncated: false,
            outer_bytes: 0,
            styles: StyleRegistry::default(),
            cell_spans_used: 0,
            footnote_blocks: document
                .footnote_targets
                .iter()
                .map(|(number, index)| (*index, *number))
                .collect(),
            footnote_ref_counts: HashMap::new(),
            current_span_map: None,
            inline_plain_pos: 0,
            wrap_text_src_spans: false,
            text_src_spans_used: 0,
        }
    }

    pub(super) fn features(&self) -> PageFeatures {
        PageFeatures {
            has_math: self.has_math,
            has_mermaid: self.has_mermaid,
            has_code: self.has_code,
            tab_width: self.tab_width,
        }
    }

    fn push_block_src_attrs(&self, out: &mut String, block_id: usize) {
        if let Some(range) = self.document.block_source_range(block_id) {
            write!(
                out,
                " data-src-start=\"{}\" data-src-end=\"{}\"",
                range.start, range.end
            )
            .ok();
        }
    }

    fn push_inner_src_attrs(&self, out: &mut String, start: usize, end: usize) {
        write!(
            out,
            " data-src-inner-start=\"{start}\" data-src-inner-end=\"{end}\""
        )
        .ok();
    }

    /// Find the enclosing `SourceSpan` for a formatted inline node covering
    /// `plain_start..plain_end`.
    fn find_inline_span(&self, plain_start: usize, plain_end: usize) -> Option<&'a SourceSpan> {
        let map = self.current_span_map?;
        map.inline_spans()
            .iter()
            .find(|span| span.plain.start == plain_start && span.plain.end == plain_end)
    }

    /// Find the leaf `SourceSpan` covering `plain_start..plain_end`.
    fn find_leaf_span(&self, plain_start: usize, plain_end: usize) -> Option<&'a SourceSpan> {
        let map = self.current_span_map?;
        map.spans()
            .iter()
            .find(|span| span.plain.start == plain_start && span.plain.end == plain_end)
    }

    fn list_item_source_range(&self, item: &ListItem) -> Option<std::ops::Range<usize>> {
        let first = item.blocks.first()?;
        let last = item.blocks.last()?;
        let first_range = self.document.block_source_range(first.id)?;
        let last_range = self.document.block_source_range(last.id)?;
        let start = self
            .document
            .block_source_map(first.id)
            .and_then(SourceSpanMap::prefix_start)
            .unwrap_or(first_range.start)
            .min(first_range.start);
        let end = last_range.end.max(start);
        (end > start).then_some(start..end)
    }

    fn render_block_inlines(&mut self, block_id: usize, inlines: &[Inline], out: &mut String) {
        let prev_map = self.current_span_map;
        let prev_pos = self.inline_plain_pos;
        let prev_wrap = self.wrap_text_src_spans;
        self.current_span_map = self.document.block_source_map(block_id);
        self.inline_plain_pos = 0;
        self.wrap_text_src_spans = inlines.len() > 1
            && self.current_span_map.is_some()
            && self.text_src_spans_used < MAX_TEXT_SRC_SPANS
            && self.remaining_html_bytes(out) > SOURCE_ATTR_HEADROOM_BYTES;
        self.render_inlines(inlines, out);
        self.current_span_map = prev_map;
        self.inline_plain_pos = prev_pos;
        self.wrap_text_src_spans = prev_wrap;
    }

    fn push_single_text_inner_attrs(&self, out: &mut String, block_id: usize, inlines: &[Inline]) {
        if inlines.len() != 1 {
            return;
        }
        let Some(Inline::Text(text)) = inlines.first() else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let Some(map) = self.document.block_source_map(block_id) else {
            return;
        };
        let Some(span) = map
            .spans()
            .iter()
            .find(|s| s.plain.start == 0 && s.plain.end == text.len())
        else {
            return;
        };
        if let Some(block_range) = self.document.block_source_range(block_id) {
            if span.source != block_range {
                self.push_inner_src_attrs(out, span.source.start, span.source.end);
            }
        }
    }

    pub(super) fn render_blocks(&mut self, blocks: &[Block], out: &mut String, top_level: bool) {
        for (index, block) in blocks.iter().enumerate() {
            if self.html_budget_exhausted(out) {
                return;
            }
            if !self.take_block_budget() {
                return;
            }
            let footnote = if top_level {
                self.footnote_blocks.get(&index).copied()
            } else {
                None
            };
            self.render_block(block, footnote, out);
            if self.html_budget_exhausted(out) {
                return;
            }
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

    /// Mark the page as truncated by the HTML byte cap.
    fn mark_html_truncated(&mut self) {
        self.truncated = true;
        self.html_truncated = true;
    }

    /// Bytes still available in the page-wide HTML byte budget.
    fn remaining_html_bytes(&self, out: &str) -> usize {
        MAX_RENDER_HTML_BYTES.saturating_sub(out.len().saturating_add(self.outer_bytes))
    }

    /// Whether the HTML byte budget is exhausted. Marks the page truncated.
    fn html_budget_exhausted(&mut self, out: &str) -> bool {
        if self.html_truncated {
            return true;
        }
        if out.len().saturating_add(self.outer_bytes) >= MAX_RENDER_HTML_BYTES {
            self.mark_html_truncated();
            return true;
        }
        false
    }

    /// Reserve enough room for a complete leaf/markup node before emitting it,
    /// so the cap never leaves an unclosed tag or a broken attribute.
    fn reserve_html_bytes(&mut self, out: &str, bytes: usize) -> bool {
        if bytes > self.remaining_html_bytes(out) {
            self.mark_html_truncated();
            false
        } else {
            true
        }
    }

    /// Append `text` escaped, staying within the page-wide HTML byte budget.
    /// When the remaining budget cannot fit the whole text, a valid UTF-8 prefix
    /// is emitted and the page is marked truncated.
    fn push_text(&mut self, out: &mut String, text: &str) {
        let remaining = self.remaining_html_bytes(out);
        // Every input byte expands to at most 6 escaped bytes (`'` -> `&#39;`).
        if text.len().saturating_mul(6) <= remaining {
            push_escaped(out, text);
            return;
        }
        if !push_escaped_limited(out, text, remaining) {
            self.mark_html_truncated();
        }
    }

    fn render_block(&mut self, block: &Block, footnote: Option<usize>, out: &mut String) {
        match &block.kind {
            BlockKind::Heading {
                level,
                inlines,
                slug,
            } => self.render_heading(block.id, *level, inlines, slug, out),
            BlockKind::Paragraph { inlines, align } => {
                if !self.reserve_html_bytes(out, 128) {
                    return;
                }
                out.push_str("<p");
                out.push_str(align_style(*align));
                self.push_block_src_attrs(out, block.id);
                self.push_single_text_inner_attrs(out, block.id, inlines);
                out.push('>');
                self.render_block_inlines(block.id, inlines, out);
                out.push_str("</p>\n");
            }
            BlockKind::List {
                ordered,
                start,
                items,
            } => self.render_list(block.id, *ordered, *start, items, footnote, out),
            BlockKind::Quote { kind, blocks } => self.render_quote(block.id, *kind, blocks, out),
            BlockKind::CodeBlock {
                lang,
                filename,
                text,
            } => self.render_code_block(block.id, lang, filename.as_deref(), text, out),
            BlockKind::MathBlock { tex } => {
                if !self.reserve_html_bytes(out, tex.len().saturating_mul(12) + 192) {
                    return;
                }
                self.has_math = true;
                out.push_str("<div class=\"qmdv-math-block\" data-tex=\"");
                push_escaped(out, tex);
                out.push('"');
                self.push_block_src_attrs(out, block.id);
                out.push('>');
                push_escaped(out, tex);
                out.push_str("</div>\n");
            }
            BlockKind::Mermaid { source } => {
                if !self.reserve_html_bytes(out, source.len().saturating_mul(6) + 192) {
                    return;
                }
                self.has_mermaid = true;
                out.push_str("<div class=\"mermaid qmdv-mermaid\"");
                self.push_block_src_attrs(out, block.id);
                out.push('>');
                self.push_text(out, source);
                out.push_str("</div>\n");
            }
            BlockKind::Rule => {
                if !self.reserve_html_bytes(out, 96) {
                    return;
                }
                out.push_str("<hr");
                self.push_block_src_attrs(out, block.id);
                out.push_str(">\n");
            }
            BlockKind::RawHtml { text } => {
                // Never interpolate raw HTML: unknown mark-up is shown verbatim
                // as escaped text, exactly like a browser would show a broken
                // tag but without ever executing it.
                if !self.reserve_html_bytes(out, text.len().saturating_mul(6) + 192) {
                    return;
                }
                out.push_str("<pre class=\"qmdv-raw-html\"");
                self.push_block_src_attrs(out, block.id);
                out.push_str("><code>");
                self.push_text(out, text);
                out.push_str("</code></pre>\n");
            }
            BlockKind::Table {
                alignments,
                header,
                rows,
            } => self.render_table(block.id, alignments, header, rows, out),
            BlockKind::Details {
                summary,
                blocks,
                open,
            } => self.render_details(block.id, summary, blocks, *open, out),
        }
    }

    fn render_heading(
        &mut self,
        block_id: usize,
        level: u8,
        inlines: &[Inline],
        slug: &str,
        out: &mut String,
    ) {
        let level = level.clamp(1, 6);
        if !self.reserve_html_bytes(out, slug.len().saturating_mul(6) + 128) {
            return;
        }
        write!(out, "<h{level} id=\"").ok();
        push_escaped(out, slug);
        out.push('"');
        self.push_block_src_attrs(out, block_id);
        self.push_single_text_inner_attrs(out, block_id, inlines);
        out.push('>');
        self.render_block_inlines(block_id, inlines, out);
        writeln!(out, "</h{level}>").ok();
    }

    fn render_quote(
        &mut self,
        block_id: usize,
        kind: AlertKind,
        blocks: &[Block],
        out: &mut String,
    ) {
        if !self.reserve_html_bytes(out, 128) {
            return;
        }
        if kind.is_alert() {
            let name = alert_name(kind);
            out.push_str("<div class=\"markdown-alert markdown-alert-");
            out.push_str(name);
            out.push('"');
            self.push_block_src_attrs(out, block_id);
            out.push_str(">\n<p class=\"markdown-alert-title\">");
            out.push_str(alert_icon(kind));
            out.push_str("<span>");
            out.push_str(kind.label());
            out.push_str("</span></p>\n");
            self.render_blocks(blocks, out, false);
            out.push_str("</div>\n");
        } else {
            out.push_str("<blockquote");
            self.push_block_src_attrs(out, block_id);
            out.push_str(">\n");
            self.render_blocks(blocks, out, false);
            out.push_str("</blockquote>\n");
        }
    }

    fn render_details(
        &mut self,
        block_id: usize,
        summary: &[Inline],
        blocks: &[Block],
        open: bool,
        out: &mut String,
    ) {
        if !self.reserve_html_bytes(out, 128) {
            return;
        }
        out.push_str("<details");
        if open {
            out.push_str(" open");
        }
        self.push_block_src_attrs(out, block_id);
        out.push_str(">\n<summary>");
        if summary.is_empty() {
            out.push_str("詳細");
        } else {
            self.render_block_inlines(block_id, summary, out);
        }
        out.push_str("</summary>\n");
        self.render_blocks(blocks, out, false);
        out.push_str("</details>\n");
    }

    fn render_list(
        &mut self,
        block_id: usize,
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
        self.push_block_src_attrs(out, block_id);
        // The back-reference target lives on the single `<li>` below; an extra
        // `id` on the `<ol>` would create a duplicate DOM id.
        out.push_str(">\n");

        for item in items {
            if self.html_budget_exhausted(out) || !self.take_block_budget() {
                break;
            }
            self.render_list_item(item, footnote, out);
            if self.html_budget_exhausted(out) {
                break;
            }
        }
        writeln!(out, "</{tag}>").ok();
    }

    fn render_list_item(&mut self, item: &ListItem, footnote: Option<usize>, out: &mut String) {
        out.push_str("<li");
        if item.checked.is_some() {
            out.push_str(" class=\"task-list-item\"");
        }
        if let Some(number) = footnote {
            write!(out, " id=\"fn-{number}\"").ok();
        }
        if let Some(range) = self.list_item_source_range(item) {
            write!(
                out,
                " data-src-start=\"{}\" data-src-end=\"{}\"",
                range.start, range.end
            )
            .ok();
        }
        out.push('>');

        let mut item_html = String::new();
        let saved_outer = self.outer_bytes;
        self.outer_bytes = saved_outer.saturating_add(out.len());
        match item.checked {
            Some(checked) => {
                match item.task_offset {
                    Some(offset) => {
                        write!(
                            item_html,
                            "<span class=\"task-check\"><input type=\"checkbox\" \
                             class=\"task-list-item-checkbox qmdv-task-cb\" \
                             data-task-offset=\"{offset}\""
                        )
                        .ok();
                        if checked {
                            item_html.push_str(" checked");
                        }
                        item_html.push_str("></span><div class=\"task-body\">");
                    }
                    None => {
                        item_html.push_str(
                            "<span class=\"task-check\"><input type=\"checkbox\" \
                             class=\"task-list-item-checkbox\"",
                        );
                        if checked {
                            item_html.push_str(" checked");
                        }
                        item_html.push_str(" disabled></span><div class=\"task-body\">");
                    }
                }
                self.render_blocks(&item.blocks, &mut item_html, false);
                item_html.push_str("</div>");
            }
            None => self.render_blocks(&item.blocks, &mut item_html, false),
        }
        self.outer_bytes = saved_outer;
        if let Some(number) = footnote {
            append_footnote_backref(&mut item_html, number);
        }
        out.push_str(&item_html);
        out.push_str("</li>\n");
    }

    fn render_table(
        &mut self,
        block_id: usize,
        alignments: &[Align],
        header: &[Vec<Vec<Inline>>],
        rows: &[Vec<Vec<Inline>>],
        out: &mut String,
    ) {
        let prev_map = self.current_span_map;
        let prev_pos = self.inline_plain_pos;
        let prev_wrap = self.wrap_text_src_spans;
        self.current_span_map = self.document.block_source_map(block_id);
        self.inline_plain_pos = 0;
        self.wrap_text_src_spans = false;

        out.push_str("<div class=\"qmdv-table-wrap\"");
        self.push_block_src_attrs(out, block_id);
        out.push_str(">\n<table>\n");
        if !header.is_empty() {
            self.render_table_section("thead", "th", alignments, header, out);
        }
        if !rows.is_empty() {
            self.render_table_section("tbody", "td", alignments, rows, out);
        }
        out.push_str("</table>\n</div>\n");

        self.current_span_map = prev_map;
        self.inline_plain_pos = prev_pos;
        self.wrap_text_src_spans = prev_wrap;
    }

    fn render_table_section(
        &mut self,
        section_tag: &str,
        cell_tag: &str,
        alignments: &[Align],
        rows: &[Vec<Vec<Inline>>],
        out: &mut String,
    ) {
        writeln!(out, "<{section_tag}>").ok();
        for row in rows {
            if self.html_budget_exhausted(out) || !self.take_block_budget() {
                break;
            }
            out.push_str("<tr>");
            for (index, cell) in row.iter().enumerate() {
                if self.html_budget_exhausted(out) {
                    break;
                }
                if index > 0 {
                    self.inline_plain_pos += 3;
                }
                let align = alignments.get(index).copied().unwrap_or(Align::None);
                write!(out, "<{cell_tag}{}>", align_style(align)).ok();
                self.render_inlines(cell, out);
                write!(out, "</{cell_tag}>").ok();
            }
            self.inline_plain_pos += 1;
            out.push_str("</tr>\n");
            if self.html_budget_exhausted(out) {
                break;
            }
        }
        writeln!(out, "</{section_tag}>").ok();
    }

    fn render_code_block(
        &mut self,
        block_id: usize,
        lang: &str,
        filename: Option<&str>,
        text: &str,
        out: &mut String,
    ) {
        let lang = clamp_label(lang, MAX_CODE_FENCE_LABEL_BYTES);
        let filename = filename
            .map(|name| clamp_label(name, MAX_CODE_FENCE_LABEL_BYTES))
            .filter(|name| !name.is_empty());
        let source = LineSource::from_text(text);
        let total = source.line_count();
        let limit = total.min(MAX_RENDER_LINES);

        // The header (file name / language / copy button) is a sibling of
        // `<pre>`, never inside it: copying `pre code` must not include it.
        // Reserve the escaped header (including the second copy of `lang` in
        // the `<code>` class) before emitting it, so even many clamped labels
        // cannot overrun the page-wide HTML byte cap.
        let header_bytes = code_block_header_budget(lang, filename);
        if !self.reserve_html_bytes(out, header_bytes) {
            return;
        }
        self.has_code = true;

        out.push_str("<div class=\"qmdv-code-block\"");
        self.push_block_src_attrs(out, block_id);
        out.push_str(">\n<div class=\"qmdv-code-header\">");
        if let Some(filename) = filename {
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
        out.push_str("</div>\n<pre class=\"qmdv-code\"");
        self.push_block_src_attrs(out, block_id);
        out.push_str("><code");
        if !lang.is_empty() {
            out.push_str(" class=\"language-");
            push_escaped(out, lang);
            out.push('"');
        }
        out.push('>');

        self.emit_code_block_lines(&source, lang, text, limit, out);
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

    fn emit_code_block_lines(
        &mut self,
        source: &LineSource,
        lang: &str,
        text: &str,
        limit: usize,
        out: &mut String,
    ) {
        // Continue the page-wide cell-span budget instead of resetting it per
        // code block; otherwise many small blocks could exceed
        // MAX_CELL_ALIGN_SPANS in total.
        let mut cell_spans_used = self.cell_spans_used;
        let mut cell_align = CellAlignment::new(wants_cell_alignment(text), &mut cell_spans_used);
        if text.len() <= MAX_HIGHLIGHTED_CODE_BLOCK_BYTES {
            let syntax = self.highlighter.syntax_for_token(lang);
            let mut light = self.highlighter.line_highlighter(syntax, false);
            let mut dark = self.highlighter.line_highlighter(syntax, true);
            for index in 0..limit {
                let Some(mut line_budget) = self.begin_code_line(out, index) else {
                    break;
                };
                let display = source
                    .display_line(index, self.tab_width)
                    .unwrap_or(std::borrow::Cow::Borrowed(""));
                let complete = push_highlighted_line(
                    out,
                    &display,
                    &mut light,
                    &mut dark,
                    &mut self.styles,
                    &mut cell_align,
                    &mut line_budget,
                );
                if !complete {
                    self.mark_html_truncated();
                    break;
                }
            }
        } else {
            for index in 0..limit {
                let Some(mut line_budget) = self.begin_code_line(out, index) else {
                    break;
                };
                let display = source
                    .display_line(index, self.tab_width)
                    .unwrap_or(std::borrow::Cow::Borrowed(""));
                let complete = push_cell_aligned(out, &display, &mut cell_align, &mut line_budget);
                if !complete {
                    self.mark_html_truncated();
                    break;
                }
            }
        }
        self.cell_spans_used = cell_spans_used;
    }

    /// Start one budgeted code line: keep [`CODE_BLOCK_TAIL_RESERVE`] bytes
    /// free for closing tags/banners and emit the separating newline. The
    /// returned per-line budget is enforced inside `push_spans` and
    /// `push_cell_aligned`, which never emit an unbalanced tag when they stop.
    fn begin_code_line(&mut self, out: &mut String, index: usize) -> Option<usize> {
        if self.html_budget_exhausted(out) {
            return None;
        }
        let remaining = self.remaining_html_bytes(out);
        if remaining <= CODE_BLOCK_TAIL_RESERVE {
            self.mark_html_truncated();
            return None;
        }
        let mut budget = remaining - CODE_BLOCK_TAIL_RESERVE;
        if index > 0 {
            out.push('\n');
            budget -= 1;
        }
        Some(budget)
    }

    fn render_inlines(&mut self, inlines: &[Inline], out: &mut String) {
        for inline in inlines {
            if self.html_budget_exhausted(out) {
                return;
            }
            self.render_inline(inline, out);
            if self.html_budget_exhausted(out) {
                return;
            }
        }
    }

    fn render_inline(&mut self, inline: &Inline, out: &mut String) {
        match inline {
            Inline::Text(text) => self.render_inline_text(text, out),
            Inline::Strong(children) => self.render_inline_formatted("strong", children, out),
            Inline::Emphasis(children) => self.render_inline_formatted("em", children, out),
            Inline::Strikethrough(children) => self.render_inline_formatted("del", children, out),
            Inline::Code(code) => self.render_inline_code(code, out),
            Inline::Link(link) => {
                let plain_start = self.inline_plain_pos;
                let plain_end = plain_start + inlines_plain_len(&link.children);
                self.render_link(&link.url, &link.children, plain_start, plain_end, out);
            }
            Inline::Image(image) => {
                self.inline_plain_pos += image.alt.len();
                self.render_image(&image.url, &image.alt, image.width, out);
            }
            Inline::SoftBreak => {
                self.inline_plain_pos += 1;
                if !self.reserve_html_bytes(out, SOFT_BREAK_HTML.len()) {
                    return;
                }
                out.push_str(SOFT_BREAK_HTML);
            }
            Inline::HardBreak => {
                self.inline_plain_pos += 1;
                out.push_str("<br>\n");
            }
            Inline::Kbd(children) => {
                out.push_str("<kbd>");
                self.render_formatted_children(children, out);
                out.push_str("</kbd>");
            }
            Inline::Superscript(children) => {
                out.push_str("<sup>");
                self.render_formatted_children(children, out);
                out.push_str("</sup>");
            }
            Inline::Subscript(children) => {
                out.push_str("<sub>");
                self.render_formatted_children(children, out);
                out.push_str("</sub>");
            }
            Inline::Math(math) => self.render_inline_math(&math.tex, math.display, out),
            Inline::FootnoteReference(reference) => {
                let number = reference.number;
                self.inline_plain_pos += decimal_digits(number);
                let count = self.footnote_ref_counts.entry(number).or_insert(0);
                *count += 1;
                let occurrence = *count;
                write!(
                    out,
                    "<sup class=\"qmdv-footnote-ref\">\
                     <a id=\"fnref-{number}"
                )
                .ok();
                if occurrence > 1 {
                    write!(out, "-{occurrence}").ok();
                }
                write!(out, "\" href=\"#fn-{number}\">{number}</a></sup>").ok();
            }
            Inline::RawHtml(text) => self.push_text(out, text),
        }
    }

    fn render_inline_text(&mut self, text: &str, out: &mut String) {
        let plain_start = self.inline_plain_pos;
        let plain_end = plain_start + text.len();
        self.inline_plain_pos = plain_end;
        let span = if self.wrap_text_src_spans
            && !text.is_empty()
            && self.text_src_spans_used < MAX_TEXT_SRC_SPANS
            && self.remaining_html_bytes(out) > SOURCE_ATTR_HEADROOM_BYTES
        {
            self.find_leaf_span(plain_start, plain_end)
        } else {
            None
        };
        if let Some(span) = span {
            let needed = text.len().saturating_mul(6) + 64;
            if self.reserve_html_bytes(out, needed) {
                self.text_src_spans_used += 1;
                write!(
                    out,
                    "<span data-src-start=\"{}\" data-src-end=\"{}\">",
                    span.source.start, span.source.end
                )
                .ok();
                self.push_text(out, text);
                out.push_str("</span>");
                return;
            }
        }
        self.push_text(out, text);
    }

    fn render_inline_formatted(&mut self, tag: &str, children: &[Inline], out: &mut String) {
        let plain_start = self.inline_plain_pos;
        let plain_end = plain_start + inlines_plain_len(children);
        out.push('<');
        out.push_str(tag);
        self.push_inline_span_attrs(out, plain_start, plain_end, children);
        out.push('>');
        self.render_formatted_children(children, out);
        out.push_str("</");
        out.push_str(tag);
        out.push('>');
    }

    fn render_inline_code(&mut self, code: &str, out: &mut String) {
        let plain_start = self.inline_plain_pos;
        let plain_end = plain_start + code.len();
        self.inline_plain_pos = plain_end;
        if !self.reserve_html_bytes(out, code.len().saturating_mul(6) + 128) {
            return;
        }
        out.push_str("<code");
        if let Some(span) = self.find_leaf_span(plain_start, plain_end) {
            write!(
                out,
                " data-src-start=\"{}\" data-src-end=\"{}\"",
                span.outer_source.start, span.outer_source.end
            )
            .ok();
            if span.source != span.outer_source {
                self.push_inner_src_attrs(out, span.source.start, span.source.end);
            }
        }
        out.push('>');
        self.push_text(out, code);
        out.push_str("</code>");
    }

    fn render_inline_math(&mut self, tex: &str, display: bool, out: &mut String) {
        let plain_start = self.inline_plain_pos;
        let plain_end = plain_start + tex.len();
        self.inline_plain_pos = plain_end;
        if !self.reserve_html_bytes(out, tex.len().saturating_mul(12) + 192) {
            return;
        }
        self.has_math = true;
        let class = if display {
            "qmdv-math-block"
        } else {
            "qmdv-math-inline"
        };
        write!(out, "<span class=\"{class}\" data-tex=\"").ok();
        push_escaped(out, tex);
        out.push('"');
        if let Some(span) = self.find_leaf_span(plain_start, plain_end) {
            write!(
                out,
                " data-src-start=\"{}\" data-src-end=\"{}\"",
                span.outer_source.start, span.outer_source.end
            )
            .ok();
        }
        out.push('>');
        push_escaped(out, tex);
        out.push_str("</span>");
    }

    fn render_formatted_children(&mut self, children: &[Inline], out: &mut String) {
        if children.len() == 1 && matches!(children.first(), Some(Inline::Text(_))) {
            let prev_wrap = self.wrap_text_src_spans;
            self.wrap_text_src_spans = false;
            self.render_inlines(children, out);
            self.wrap_text_src_spans = prev_wrap;
        } else {
            self.render_inlines(children, out);
        }
    }

    fn push_inline_span_attrs(
        &self,
        out: &mut String,
        plain_start: usize,
        plain_end: usize,
        children: &[Inline],
    ) {
        if let Some(span) = self.find_inline_span(plain_start, plain_end) {
            write!(
                out,
                " data-src-start=\"{}\" data-src-end=\"{}\"",
                span.outer_source.start, span.outer_source.end
            )
            .ok();
            let inner = if span.source != span.outer_source {
                Some(span.source.clone())
            } else if children.len() == 1 && matches!(children.first(), Some(Inline::Text(_))) {
                self.find_leaf_span(plain_start, plain_end)
                    .filter(|leaf| leaf.source != span.outer_source)
                    .map(|leaf| leaf.source.clone())
            } else {
                None
            };
            if let Some(inner) = inner {
                self.push_inner_src_attrs(out, inner.start, inner.end);
            }
        }
    }

    fn render_link(
        &mut self,
        url: &str,
        children: &[Inline],
        plain_start: usize,
        plain_end: usize,
        out: &mut String,
    ) {
        if !self.reserve_html_bytes(out, url.len().saturating_mul(6) + 256) {
            return;
        }
        match classify_link(url, Path::new("")) {
            LinkTarget::Anchor(fragment) => {
                out.push_str("<a class=\"qmdv-anchor-link\" href=\"#");
                push_escaped(out, &fragment);
                out.push('"');
                self.push_inline_span_attrs(out, plain_start, plain_end, children);
                out.push('>');
                self.render_formatted_children(children, out);
                out.push_str("</a>");
            }
            LinkTarget::External(external) => {
                // The bundled asset origin is the page's own origin: emitting
                // it as a real link would let the WebView navigate away from
                // the rendered document, so it is inert like a blocked link.
                if is_asset_origin(&external) {
                    out.push_str("<span class=\"qmdv-link-blocked\"");
                    self.push_inline_span_attrs(out, plain_start, plain_end, children);
                    out.push('>');
                    self.render_formatted_children(children, out);
                    out.push_str("</span>");
                    return;
                }
                out.push_str("<a href=\"");
                push_escaped(out, &external);
                out.push_str("\" rel=\"noopener noreferrer\" referrerpolicy=\"no-referrer\"");
                self.push_inline_span_attrs(out, plain_start, plain_end, children);
                out.push('>');
                self.render_formatted_children(children, out);
                out.push_str("</a>");
            }
            LinkTarget::File(path) => {
                // SAF documents cannot be navigated to from the WebView, so the
                // path is only kept as inert metadata for a future in-app open.
                // A `<span>` (rather than `href="#"`) avoids a jump to the top.
                out.push_str("<span class=\"qmdv-file-link\" data-path=\"");
                push_escaped(out, &path.to_string_lossy());
                out.push('"');
                self.push_inline_span_attrs(out, plain_start, plain_end, children);
                out.push('>');
                self.render_formatted_children(children, out);
                out.push_str("</span>");
            }
            LinkTarget::None => {
                out.push_str("<span class=\"qmdv-link-blocked\"");
                self.push_inline_span_attrs(out, plain_start, plain_end, children);
                out.push('>');
                self.render_formatted_children(children, out);
                out.push_str("</span>");
            }
        }
    }

    fn render_image(&mut self, url: &str, alt: &str, width: Option<u32>, out: &mut String) {
        let alt = if alt.is_empty() { "画像" } else { alt };
        if let Some(remote) = remote_image_src(url) {
            // Remote images never carry a direct `src`: the WebView has no
            // external network access. The Android host swaps
            // `data-remote-src` for a pinned `/remote-media/<token>` URL only
            // when the user enabled remote images and the fetcher accepted the
            // URL (SSRF / size / format checks happen on the host).
            self.push_image_placeholder(alt, "data-remote-src", remote, width, out);
            return;
        }
        let Some(path) = local_image_src(url) else {
            if !self.reserve_html_bytes(out, alt.len().saturating_mul(6) + 96) {
                return;
            }
            out.push_str(
                "<span class=\"qmdv-image-blocked\" title=\"外部画像は読み込みません\">[画像: ",
            );
            push_escaped(out, alt);
            out.push_str("]</span>");
            return;
        };
        // Placeholder only: the WebView must not request the file, and SAF
        // documents are not reachable from the asset origin. The Android host
        // resolves `data-src` against the open SAF tree (decoding and
        // normalising once) and then fills `src` with a local-media token URL.
        // Keep leading `..` segments and percent escapes untouched here so the
        // host can resolve (`../shared/pic.png`) or reject (`../../outside.png`)
        // them against the document's real folder.
        self.push_image_placeholder(alt, "data-src", path, width, out);
    }

    fn push_image_placeholder(
        &mut self,
        alt: &str,
        src_attr: &str,
        src_value: &str,
        width: Option<u32>,
        out: &mut String,
    ) {
        // Escape expansion upper bound for the whole placeholder markup. If it
        // cannot fit, skip the entire node instead of leaving a half-open tag.
        let needed = 256usize
            .saturating_add(alt.len().saturating_mul(18))
            .saturating_add(src_value.len().saturating_mul(12));
        if !self.reserve_html_bytes(out, needed) {
            return;
        }
        out.push_str("<span class=\"qmdv-image\" role=\"img\" alt=\"");
        push_escaped(out, alt);
        write!(out, "\" {src_attr}=\"").ok();
        push_escaped(out, src_value);
        out.push('"');
        if let Some(width) = width {
            write!(out, " data-width=\"{width}\"").ok();
        }
        write!(out, "><img class=\"qmdv-md-img\" {src_attr}=\"").ok();
        push_escaped(out, src_value);
        out.push_str("\" alt=\"");
        push_escaped(out, alt);
        out.push_str("\"><span class=\"qmdv-image-fallback\">");
        push_escaped(out, alt);
        out.push_str("</span></span>");
    }
}

fn code_block_header_budget(lang: &str, filename: Option<&str>) -> usize {
    let mut header_bytes = 256usize
        .saturating_add(COPY_ICON_SVG.len())
        .saturating_add(CODE_BLOCK_TAIL_RESERVE);
    if let Some(name) = filename {
        header_bytes = header_bytes
            .saturating_add(48)
            .saturating_add(name.len().saturating_mul(6));
    }
    header_bytes = header_bytes
        .saturating_add(48)
        .saturating_add(lang.len().saturating_mul(6));
    if !lang.is_empty() {
        header_bytes = header_bytes
            .saturating_add(32)
            .saturating_add(lang.len().saturating_mul(6));
    }
    header_bytes
}

/// Return the relative path of a local Markdown image destination, or `None`
/// for remote/unsafe image URLs (which stay blocked placeholders).
///
/// Only the fragment / query suffix is stripped; leading `..` segments and
/// percent-encoding are preserved for the Android host, which decodes and
/// normalises the path exactly once against the document's SAF directory.
fn local_image_src(url: &str) -> Option<&str> {
    let url = url.trim_start_matches(|c: char| c.is_whitespace() || c.is_control());
    if url.is_empty() || url.starts_with('#') {
        return None;
    }
    // Absolute paths (`/x`, `//host/x`) and Windows/UNC paths (`\x`, `\\x`,
    // `C:\x`, `C:/x`) are never relative to the document's folder.
    if url.starts_with('/') || url.starts_with('\\') || url.starts_with('~') {
        return None;
    }
    let bytes = url.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    // Reject every URI scheme (`http:`, `https:`, `file:`, `data:`,
    // `javascript:`, …). A colon only starts a scheme before a path separator.
    if let Some(colon) = url.find(':') {
        let scheme = &url[..colon];
        if !scheme.contains(['/', '\\', '?', '#']) {
            return None;
        }
    }
    // Drop any query string / fragment without touching percent escapes.
    let path = url.split(['#', '?']).next().unwrap_or("");
    if path.is_empty() || path == "." || path == ".." {
        return None;
    }
    Some(path)
}

/// Return the validated `http(s)` URL of a remote Markdown image, or `None`
/// for every other scheme/path.
///
/// Only `http://` and `https://` with a non-empty host are accepted. Userinfo,
/// backslashes, whitespace/control characters, absolute/UNC paths, the app's
/// own asset origin and every other scheme (`javascript:`, `data:`, `file:`,
/// …) stay blocked placeholders.
fn remote_image_src(url: &str) -> Option<&str> {
    let url = url.trim_matches(|c: char| c.is_whitespace() || c.is_control());
    if url.is_empty() || url.len() > MAX_REMOTE_IMAGE_URL_BYTES {
        return None;
    }
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = if authority.starts_with('[') {
        let end = authority.find(']')?;
        &authority[1..end]
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    if host.is_empty() || is_asset_origin(url) {
        return None;
    }
    Some(url)
}

/// Insert the footnote back-reference inside the last paragraph, before its
/// closing `</p>`, so it sits inline at the end of the text instead of on a
/// separate line. Non-paragraph endings keep the anchor appended at the end.
fn append_footnote_backref(html: &mut String, number: usize) {
    let anchor = format!("<a class=\"qmdv-footnote-backref\" href=\"#fnref-{number}\">↩</a>");
    let trimmed_end = html.trim_end().len();
    if trimmed_end >= 4 && html[..trimmed_end].ends_with("</p>") {
        html.insert_str(trimmed_end - 4, &anchor);
    } else {
        html.push_str(&anchor);
    }
}

/// Crisp inline SVG icon for GitHub alert titles (all drawn with currentColor).
fn alert_icon(kind: AlertKind) -> &'static str {
    const NOTE: &str = concat!(
        "<svg class=\"qmdv-alert-icon\" viewBox=\"0 0 16 16\" width=\"16\" height=\"16\" ",
        "fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.5\" ",
        "stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\" ",
        "focusable=\"false\"><circle cx=\"8\" cy=\"8\" r=\"6.5\"/>",
        "<path d=\"M8 7.2v4\"/><path d=\"M8 4.6h.01\"/></svg>"
    );
    const TIP: &str = concat!(
        "<svg class=\"qmdv-alert-icon\" viewBox=\"0 0 16 16\" width=\"16\" height=\"16\" ",
        "fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.5\" ",
        "stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\" ",
        "focusable=\"false\"><path d=\"M8 1.8a4.2 4.2 0 0 0-2.6 7.5c.4.4.6.9.6 1.4h4",
        "c0-.5.2-1 .6-1.4A4.2 4.2 0 0 0 8 1.8Z\"/>",
        "<path d=\"M6.4 13.4h3.2\"/><path d=\"M7 11h2\"/></svg>"
    );
    const IMPORTANT: &str = concat!(
        "<svg class=\"qmdv-alert-icon\" viewBox=\"0 0 16 16\" width=\"16\" height=\"16\" ",
        "fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.5\" ",
        "stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\" ",
        "focusable=\"false\"><circle cx=\"8\" cy=\"8\" r=\"6.5\"/>",
        "<path d=\"M8 4.8v4.4\"/><path d=\"M8 11.8h.01\"/></svg>"
    );
    const WARNING: &str = concat!(
        "<svg class=\"qmdv-alert-icon\" viewBox=\"0 0 16 16\" width=\"16\" height=\"16\" ",
        "fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.5\" ",
        "stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\" ",
        "focusable=\"false\"><path d=\"M8 2.1 14.4 13.2H1.6L8 2.1Z\"/>",
        "<path d=\"M8 6.1v3.5\"/><path d=\"M8 11.6h.01\"/></svg>"
    );
    const CAUTION: &str = concat!(
        "<svg class=\"qmdv-alert-icon\" viewBox=\"0 0 16 16\" width=\"16\" height=\"16\" ",
        "fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.5\" ",
        "stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\" ",
        "focusable=\"false\"><path d=\"M5.3 1.8h5.4l3 3v5.4l-3 3H5.3l-3-3V4.8l3-3Z\"/>",
        "<path d=\"M8 4.7v3.9\"/><path d=\"M8 11.1h.01\"/></svg>"
    );
    match kind {
        AlertKind::Note => NOTE,
        AlertKind::Tip => TIP,
        AlertKind::Important => IMPORTANT,
        AlertKind::Warning => WARNING,
        AlertKind::Caution => CAUTION,
        AlertKind::Plain => NOTE,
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

fn inlines_plain_len(inlines: &[Inline]) -> usize {
    let mut len = 0usize;
    for inline in inlines {
        len += match inline {
            Inline::Text(text) | Inline::Code(text) => text.len(),
            Inline::RawHtml(_) => 0,
            Inline::Math(math) => math.tex.len(),
            Inline::Image(image) => image.alt.len(),
            Inline::SoftBreak | Inline::HardBreak => 1,
            Inline::FootnoteReference(reference) => decimal_digits(reference.number),
            Inline::Strong(children)
            | Inline::Emphasis(children)
            | Inline::Strikethrough(children)
            | Inline::Kbd(children)
            | Inline::Superscript(children)
            | Inline::Subscript(children) => inlines_plain_len(children),
            Inline::Link(link) => inlines_plain_len(&link.children),
        };
    }
    len
}
