//! Markdown (GFM) document model built on top of `pulldown-cmark`.
//!
//! The model is a lightweight, owned AST that is intentionally easy to extend
//! in later phases (tables, math, mermaid, etc.). It records, for every block,
//! the 1-based source line range it came from and a stable, dense `id` that the
//! renderer uses as a height-cache key.

mod parser;
mod source_map;
mod task_toggle;
mod types;

#[cfg(test)]
mod tests;

pub use task_toggle::{toggle_task_checkbox, toggle_task_checkbox_bytes};
pub use types::{
    AlertKind, Align, Block, BlockKind, Document, Footnote, FootnoteRefInline, ImageInline, Inline,
    LinkInline, ListItem, MathInline, OutlineItem, SourceSpan, SourceSpanMap,
};

pub(crate) use parser::{dedupe_slug, slugify};
#[cfg(test)]
use parser::{flatten_text, parse_code_fence_info};

impl Document {
    /// Parse Markdown (GFM subset: tables, strikethrough, task lists, alerts)
    /// into a [`Document`].
    pub fn parse(markdown: &str) -> Document {
        Self::parse_inner(markdown, 0, Align::None, Some(0))
    }

    /// Parse with an HTML nesting depth and an inherited paragraph alignment.
    ///
    /// HTML content (`<details>`, `<div align>`, …) is re-parsed through this
    /// entry point; `depth` is capped by `MAX_HTML_DEPTH` so hostile deeply
    /// nested documents cannot recurse without bound. `base_offset` is the
    /// byte offset of `markdown` in the original document source, or `None`
    /// when the text was transformed/extracted and offsets cannot be mapped
    /// safely (task-list offsets are then intentionally dropped rather than
    /// pointing at the wrong bytes).
    pub(crate) fn parse_inner(
        markdown: &str,
        depth: u8,
        align: Align,
        base_offset: Option<usize>,
    ) -> Document {
        parser::parse_document(markdown, depth, align, base_offset)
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
