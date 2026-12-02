//! Safe top-level section splitting for very large Markdown sources.
//!
//! Parsing an 8 MB document into a full AST costs well over the viewer's RAM
//! budget, so the eventual chunked renderer parses one section at a time. This
//! module only *finds* section boundaries with a cheap single pass: it never
//! builds an AST, never allocates per line and never splits inside a fenced
//! code block, HTML comment, `<details>` block or `$$` math block.

use std::ops::Range;

/// Default target size of one section (48 KiB).
pub const TARGET_SECTION_BYTES: usize = 48 * 1024;

/// One contiguous, independently parseable slice of the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Byte range in the source text.
    pub byte_range: Range<usize>,
    /// 1-based source line where the section starts.
    pub start_line: usize,
    /// Number of source lines in the section (at least 1).
    pub line_count: usize,
}

impl Section {
    /// Source slice for this section.
    pub fn slice<'a>(&self, source: &'a str) -> &'a str {
        &source[self.byte_range.clone()]
    }
}

/// Split `source` into sections of roughly `target` bytes.
///
/// Boundaries are chosen at blank lines outside fenced code, HTML comments,
/// `<details>` blocks and `$$` math. A construct that is itself larger than
/// `target` stays in one section (a code fence cannot be parsed in halves).
pub fn split_sections(source: &str, target: usize) -> Vec<Section> {
    let target = target.max(1024);
    if source.is_empty() {
        return Vec::new();
    }

    // Byte offset of each line start plus the end of the source.
    let mut boundaries: Vec<usize> = Vec::new();
    boundaries.push(0);
    for (index, byte) in source.bytes().enumerate() {
        if byte == b'\n' {
            boundaries.push(index + 1);
        }
    }
    if *boundaries.last().unwrap_or(&0) < source.len() {
        boundaries.push(source.len());
    }
    // `boundaries` now holds line starts with a final sentinel end offset.
    let line_count = boundaries.len() - 1;

    let mut sections = Vec::new();
    let mut section_start_line = 0usize;
    let mut section_start_byte = 0usize;

    let mut fence: Option<(u8, usize)> = None;
    let mut in_comment = false;
    let mut details_depth = 0usize;
    let mut in_math = false;

    for line_index in 0..line_count {
        let start = boundaries[line_index];
        let end = boundaries[line_index + 1];
        let raw = &source[start..end];
        let line = raw.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim_start();

        // Fenced code blocks.
        if let Some((marker, length)) = fence {
            if trimmed.len() >= length && trimmed.bytes().take(length).all(|byte| byte == marker) {
                fence = None;
            }
        } else if !in_comment && !in_math {
            if let Some(marker) = fence_marker(trimmed) {
                fence = Some(marker);
            }
        }

        if fence.is_some() {
            continue;
        }

        // HTML comments (may span lines).
        if in_comment {
            if line.contains("-->") {
                in_comment = false;
            }
            continue;
        }
        if let Some(rest) = line.split_once("<!--") {
            if !rest.1.contains("-->") {
                in_comment = true;
                continue;
            }
        }

        // `$$` display math.
        if in_math {
            if line.matches("$$").count() % 2 == 1 {
                in_math = false;
            }
            continue;
        }
        if trimmed == "$$" || (trimmed.starts_with("$$") && trimmed.matches("$$").count() % 2 == 1)
        {
            in_math = true;
            continue;
        }

        // `<details>` containers may contain blank lines; never split inside.
        let opens = line.matches("<details").count();
        let closes = line.matches("</details>").count();
        details_depth = details_depth.saturating_add(opens).saturating_sub(closes);
        if details_depth > 0 {
            continue;
        }

        // A blank line outside every construct is a safe boundary.
        let blank = trimmed.is_empty();
        let used = end - section_start_byte;
        if blank && used >= target {
            sections.push(Section {
                byte_range: section_start_byte..end,
                start_line: section_start_line + 1,
                line_count: line_index + 1 - section_start_line,
            });
            section_start_line = line_index + 1;
            section_start_byte = end;
        }
    }

    if section_start_byte < source.len() {
        sections.push(Section {
            byte_range: section_start_byte..source.len(),
            start_line: section_start_line + 1,
            line_count: line_count - section_start_line,
        });
    }
    sections
}

/// Fence opener: three or more backticks or tildes at the start of a line.
fn fence_marker(trimmed: &str) -> Option<(u8, usize)> {
    let marker = *trimmed.as_bytes().first()?;
    if marker != b'`' && marker != b'~' {
        return None;
    }
    let length = trimmed.bytes().take_while(|byte| *byte == marker).count();
    (length >= 3).then_some((marker, length))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_covers(source: &str, sections: &[Section]) {
        let mut cursor = 0usize;
        for section in sections {
            assert_eq!(section.byte_range.start, cursor, "gap or overlap");
            assert!(section.byte_range.end > section.byte_range.start);
            cursor = section.byte_range.end;
        }
        assert_eq!(cursor, source.len(), "sections must cover the source");
    }

    #[test]
    fn splits_at_blank_lines_and_covers_everything() {
        let mut source = String::new();
        for index in 0..40 {
            source.push_str(&format!("paragraph {index} with some words\n\n"));
        }
        let sections = split_sections(&source, 1024);
        assert!(sections.len() > 1, "expected several sections");
        assert_covers(&source, &sections);
        assert_eq!(sections[0].start_line, 1);
        for section in &sections {
            assert!(section.line_count >= 1);
            assert!(!section.slice(&source).is_empty());
        }
    }

    #[test]
    fn never_splits_inside_a_fenced_code_block() {
        let mut source = String::from("intro\n\n```rust\n");
        for index in 0..500 {
            source.push_str(&format!("fn f{index}() {{}}\n"));
        }
        source.push_str("```\n\nafter\n");
        let sections = split_sections(&source, 1024);
        for section in &sections {
            let slice = section.slice(&source);
            assert_eq!(
                slice.matches("```").count() % 2,
                0,
                "section split a fence: {}",
                &slice[..slice.len().min(40)]
            );
        }
        assert_covers(&source, &sections);
    }

    #[test]
    fn never_splits_inside_details_or_comments() {
        let mut source = String::from("<details>\n<summary>x</summary>\n\n");
        for index in 0..300 {
            source.push_str(&format!("line {index}\n\n"));
        }
        source.push_str("</details>\n\n<!--\n");
        for index in 0..300 {
            source.push_str(&format!("comment {index}\n\n"));
        }
        source.push_str("-->\n\nend\n");
        let sections = split_sections(&source, 512);
        let mut saw_details = false;
        for section in &sections {
            let slice = section.slice(&source);
            if slice.contains("<details") {
                saw_details = true;
                assert!(
                    slice.contains("</details>"),
                    "details split across sections"
                );
            }
            if slice.contains("<!--") {
                assert!(slice.contains("-->"), "comment split across sections");
            }
        }
        assert!(saw_details);
        assert_covers(&source, &sections);
    }

    #[test]
    fn an_oversized_fence_stays_in_one_section() {
        let mut source = String::from("before\n\n```\n");
        for index in 0..2000 {
            source.push_str(&format!("code {index}\n"));
        }
        source.push_str("```\n\nafter\n");
        let sections = split_sections(&source, 1024);
        let fenced: Vec<_> = sections
            .iter()
            .filter(|section| section.slice(&source).contains("```"))
            .collect();
        assert_eq!(fenced.len(), 1, "the fence must not be cut");
        assert_covers(&source, &sections);
    }

    #[test]
    fn empty_source_has_no_sections() {
        assert!(split_sections("", 1024).is_empty());
    }
}
