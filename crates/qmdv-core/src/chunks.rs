//! Safe top-level section splitting for very large Markdown sources.
//!
//! Parsing an 8 MB document into a full AST costs well over the viewer's RAM
//! budget, so the eventual chunked renderer parses one section at a time. This
//! module only *finds* section boundaries with a cheap single pass: it never
//! builds an AST, never allocates per line and never splits inside a fenced
//! code block, HTML comment, `<details>` block or `$$` math block.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

/// Default target size of one section (48 KiB).
pub const TARGET_SECTION_BYTES: usize = 48 * 1024;

/// Sources up to this size are parsed into one full AST (the exact, cached
/// layout path). Larger sources use [`ChunkedMarkdown`].
pub const FULL_PARSE_BYTES: usize = 512 * 1024;

/// Hard upper bound for a chunked Markdown source (16 MiB).
///
/// Beyond this the tab falls back to the virtualised code viewer; the source
/// is still readable but is not rendered as Markdown.
pub const MAX_MARKDOWN_BYTES: usize = 16 * 1024 * 1024;

/// Hard upper bound for one section. A construct that never closes (a runaway
/// `<details>`, a fence opened by an inline-code line, …) must still not be
/// parsed as a single multi-megabyte AST, so sections are force-split at a line
/// boundary once they exceed this size.
pub const MAX_SECTION_BYTES: usize = 256 * 1024;

/// One contiguous, independently parseable slice of the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Byte range in the source text.
    pub byte_range: Range<usize>,
    /// 1-based source line where the section starts.
    pub start_line: usize,
    /// Number of source lines in the section (at least 1).
    pub line_count: usize,
    /// Cheap visual-line estimate (wrapped at ~90 chars, blank lines skipped).
    ///
    /// Used as the initial scroll-height guess for sections that have not been
    /// parsed yet; the real height replaces it once the section is displayed.
    pub estimated_lines: u32,
}

impl Section {
    /// Source slice for this section.
    pub fn slice<'a>(&self, source: &'a str) -> &'a str {
        &source[self.byte_range.clone()]
    }
}

/// A heading found by the cheap outline scanner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkHeading {
    /// Heading level (1–6).
    pub level: u8,
    /// Visible heading text (Markdown inline markup left as written).
    pub text: String,
    /// GitHub-style unique anchor slug.
    pub slug: String,
    /// Index into [`ChunkedMarkdown::sections`].
    pub section: usize,
    /// 1-based source line of the heading.
    pub line: usize,
}

impl ChunkHeading {
    /// Whether `fragment` (with or without a leading `#`) addresses this
    /// heading, accepting both raw and GitHub-normalized slugs.
    pub fn matches(&self, fragment: &str) -> bool {
        let fragment = fragment.trim_start_matches('#');
        if fragment.is_empty() {
            return false;
        }
        let normalized = crate::doc::slugify(fragment);
        let lower = fragment.to_lowercase();
        self.slug == fragment || self.slug == normalized || self.slug.to_lowercase() == lower
    }
}

/// A very large Markdown source split into lazily parsed sections.
///
/// The whole source text is kept once (shared, `Arc<str>`) together with a
/// lightweight section index and outline. No AST is built until a section
/// becomes visible (see the app's chunk view), which keeps an 8 MiB document
/// inside the viewer's RAM budget.
#[derive(Debug, Clone)]
pub struct ChunkedMarkdown {
    source: Arc<str>,
    sections: Vec<Section>,
    headings: Vec<ChunkHeading>,
}

impl ChunkedMarkdown {
    /// Split `source` into sections and scan its headings.
    pub fn build(source: Arc<str>) -> Self {
        let mut sections = split_sections(&source, TARGET_SECTION_BYTES);
        for section in &mut sections {
            section.estimated_lines = estimate_visual_lines(section.slice(&source));
        }
        let headings = scan_headings(&source, &sections);
        Self {
            source,
            sections,
            headings,
        }
    }

    /// The complete source text.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Shared handle to the source (used by the search index without copying).
    pub fn shared_source(&self) -> Arc<str> {
        self.source.clone()
    }

    /// Section index.
    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// Scanned headings in document order.
    pub fn headings(&self) -> &[ChunkHeading] {
        &self.headings
    }

    /// Total source size in bytes.
    pub fn len(&self) -> usize {
        self.source.len()
    }

    /// Whether the source is empty.
    pub fn is_empty(&self) -> bool {
        self.source.is_empty()
    }

    /// Section containing `byte_offset`.
    pub fn section_at_byte(&self, byte_offset: usize) -> Option<usize> {
        let index = self
            .sections
            .partition_point(|section| section.byte_range.end <= byte_offset);
        (index < self.sections.len()).then_some(index)
    }

    /// Heading whose anchor matches `fragment` (leading `#` accepted).
    pub fn find_heading(&self, fragment: &str) -> Option<&ChunkHeading> {
        self.headings
            .iter()
            .find(|heading| heading.matches(fragment))
    }
}

/// Roughly how many wrapped visual lines a section will occupy.
///
/// This never parses Markdown: it only counts non-blank source lines and
/// charges long lines extra for wrapping at a conservative 90 characters.
fn estimate_visual_lines(slice: &str) -> u32 {
    let mut lines = 0u32;
    for line in slice.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let chars = trimmed.chars().count() as u32;
        lines += (chars / 90).max(1);
    }
    lines.max(1)
}

/// Collect ATX headings outside fenced code, HTML comments and `$$` math.
pub fn scan_headings(source: &str, sections: &[Section]) -> Vec<ChunkHeading> {
    let mut headings = Vec::new();
    let mut used: HashMap<String, usize> = HashMap::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut in_comment = false;
    let mut in_math = false;
    let mut section = 0usize;
    let mut line_number = 0usize;

    for line in source.split_inclusive('\n') {
        line_number += 1;
        let raw = line.trim_end_matches(['\r', '\n']);
        let trimmed = raw.trim_start();

        if let Some((marker, length)) = fence {
            if is_fence_close(raw, marker, length) {
                fence = None;
            }
            continue;
        }
        if !in_comment && !in_math {
            if let Some(marker) = fence_marker(raw) {
                fence = Some(marker);
                continue;
            }
        }
        if in_comment {
            if raw.contains("-->") {
                in_comment = false;
            }
            continue;
        }
        // Only a line-leading `<!--` opens a block comment; inline mentions and
        // code spans must not hide the rest of the document's headings.
        let indent = raw.len() - raw.trim_start_matches(' ').len();
        let leading_comment =
            indent <= 3 && !raw[indent..].starts_with('\t') && raw[indent..].starts_with("<!--");
        if leading_comment && !raw[indent..].contains("-->") {
            in_comment = true;
            continue;
        }
        if in_math {
            if raw.matches("$$").count() % 2 == 1 {
                in_math = false;
            }
            continue;
        }
        if trimmed == "$$" || (trimmed.starts_with("$$") && trimmed.matches("$$").count() % 2 == 1)
        {
            in_math = true;
            continue;
        }

        // Advance to the section containing this line.
        while section + 1 < sections.len() && sections[section + 1].start_line <= line_number {
            section += 1;
        }

        if let Some((level, text)) = atx_heading(raw) {
            let slug = dedupe_slug(&crate::doc::slugify(&text), &mut used);
            headings.push(ChunkHeading {
                level,
                text,
                slug,
                section,
                line: line_number,
            });
        }
    }
    headings
}

/// Parse an ATX heading (`## Title`), returning its level and trimmed text.
fn atx_heading(line: &str) -> Option<(u8, String)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 || line[indent..].starts_with('\t') {
        return None;
    }
    let trimmed = &line[indent..];
    let level = trimmed.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &trimmed[level..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let mut text = rest.trim();
    // Strip an optional closing sequence (`## Title ##`).
    let without_closing = text.trim_end_matches('#');
    if without_closing.len() != text.len()
        && (without_closing.is_empty() || without_closing.ends_with([' ', '\t']))
    {
        text = without_closing.trim_end();
    }
    if text.is_empty() {
        return None;
    }
    Some((level as u8, text.to_owned()))
}

/// GitHub-style unique slug: duplicates become `slug-1`, `slug-2`, …
fn dedupe_slug(base: &str, used: &mut HashMap<String, usize>) -> String {
    if !used.contains_key(base) {
        used.insert(base.to_owned(), 0);
        return base.to_owned();
    }
    let mut counter = *used.get(base).expect("present");
    loop {
        counter += 1;
        let candidate = format!("{base}-{counter}");
        if !used.contains_key(&candidate) {
            used.insert(base.to_owned(), counter);
            used.insert(candidate.clone(), 0);
            return candidate;
        }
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

    let mut sections = Vec::new();
    let mut section_start_line = 0usize;
    let mut section_start_byte = 0usize;

    let mut fence: Option<(u8, usize)> = None;
    let mut in_comment = false;
    let mut details_depth = 0usize;
    let mut in_math = false;

    // Walk the source line by line without materialising a per-line offset
    // table (which cost several MB for an 8 MiB source).
    let mut cursor = 0usize;
    let mut total_lines = 0usize;
    for (line_index, raw) in source.split_inclusive('\n').enumerate() {
        total_lines = line_index + 1;
        let start = cursor;
        let end = cursor + raw.len();
        cursor = end;
        let line = raw.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim_start();

        // Hard cap: never hand a multi-megabyte slice to the parser, even when
        // an unterminated construct would otherwise suppress every boundary.
        if start.saturating_sub(section_start_byte) >= MAX_SECTION_BYTES
            && line_index > section_start_line
        {
            sections.push(Section {
                byte_range: section_start_byte..start,
                start_line: section_start_line + 1,
                line_count: line_index - section_start_line,
                estimated_lines: 0,
            });
            section_start_line = line_index;
            section_start_byte = start;
        }

        // Fenced code blocks.
        if let Some((marker, length)) = fence {
            if is_fence_close(line, marker, length) {
                fence = None;
            }
        } else if !in_comment && !in_math {
            if let Some(marker) = fence_marker(line) {
                fence = Some(marker);
            }
        }

        if fence.is_some() {
            continue;
        }

        // HTML comments (may span lines). Only a line-leading `<!--` opens a
        // block comment; an inline comment or a code-span mention does not.
        if in_comment {
            if line.contains("-->") {
                in_comment = false;
            }
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        let tag_line = indent <= 3 && !line[indent..].starts_with('\t');
        let block_comment = tag_line && line[indent..].starts_with("<!--");
        let complete_comment = block_comment && line[indent..].contains("-->");
        if block_comment && !complete_comment {
            in_comment = true;
            continue;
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
        // Only line-leading HTML tags count, and a complete `<!-- ... -->`
        // line is skipped so a commented-out tag cannot open a container.
        if !complete_comment {
            if let Some(delta) = details_delta(line) {
                details_depth = details_depth.saturating_add_signed(delta);
            }
        }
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
                estimated_lines: 0,
            });
            section_start_line = line_index + 1;
            section_start_byte = end;
        }
    }

    if section_start_byte < source.len() {
        sections.push(Section {
            byte_range: section_start_byte..source.len(),
            start_line: section_start_line + 1,
            line_count: total_lines - section_start_line,
            estimated_lines: 0,
        });
    }
    sections
}

/// Fence opener: three or more backticks or tildes at the start of a line.
///
/// CommonMark rules that matter to the splitter: the fence may be indented by
/// at most three spaces, and a backtick fence's info string may not contain a
/// backtick (so an inline-code line like ```` ```inline``` ```` is not a fence).
fn fence_marker(line: &str) -> Option<(u8, usize)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 || line[indent..].starts_with('\t') {
        return None;
    }
    let rest = &line[indent..];
    let marker = *rest.as_bytes().first()?;
    if marker != b'`' && marker != b'~' {
        return None;
    }
    let length = rest.bytes().take_while(|byte| *byte == marker).count();
    if length < 3 {
        return None;
    }
    let info = &rest[length..];
    if marker == b'`' && info.contains('`') {
        return None;
    }
    Some((marker, length))
}

/// Whether `line` closes a fence opened with `marker` repeated `length` times.
///
/// The closing fence may be indented up to three spaces and must be followed
/// only by whitespace (a longer run of the marker, then blanks).
fn is_fence_close(line: &str, marker: u8, length: usize) -> bool {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 || line[indent..].starts_with('\t') {
        return false;
    }
    let rest = &line[indent..];
    let count = rest.bytes().take_while(|byte| *byte == marker).count();
    count >= length && rest[count..].trim().is_empty()
}

/// Net `<details>` open/close delta for a line-leading HTML tag.
///
/// Returns `None` for lines that do not start with `<` (after at most three
/// spaces), which filters prose mentions and inline code.
fn details_delta(line: &str) -> Option<isize> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 || line[indent..].starts_with('\t') {
        return None;
    }
    let rest = &line[indent..];
    if !rest.starts_with('<') {
        return None;
    }
    let lower = rest.to_ascii_lowercase();
    let opens = count_tag(&lower, "<details");
    let closes = count_tag(&lower, "</details");
    (opens != 0 || closes != 0).then_some(opens as isize - closes as isize)
}

/// Count `tag` occurrences that end at a tag boundary (`>` or whitespace).
fn count_tag(haystack: &str, tag: &str) -> usize {
    haystack
        .match_indices(tag)
        .filter(
            |(index, _)| match haystack[index + tag.len()..].chars().next() {
                None => true,
                Some(next) => next == '>' || next.is_whitespace(),
            },
        )
        .count()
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

    #[test]
    fn chunked_markdown_scans_headings_outside_fences() {
        let mut source = String::from("# One\n\ntext\n\n```md\n# not a heading\n```\n\n## Two\n\n<!--\n# hidden\n-->\n\n### Three\n");
        for index in 0..200 {
            source.push_str(&format!("\nparagraph {index}\n"));
        }
        source.push_str("\n## Two\n\n# One\n");
        let chunked = ChunkedMarkdown::build(Arc::from(source));
        let texts: Vec<&str> = chunked.headings().iter().map(|h| h.text.as_str()).collect();
        assert_eq!(texts, vec!["One", "Two", "Three", "Two", "One"]);
        assert_eq!(
            chunked.headings()[0].slug,
            "one",
            "fenced/comment headings must be ignored"
        );
        assert_eq!(chunked.headings()[3].slug, "two-1");
        assert_eq!(chunked.headings()[4].slug, "one-1");
        for heading in chunked.headings() {
            assert!(heading.section < chunked.sections().len());
            let section = &chunked.sections()[heading.section];
            assert!(heading.line >= section.start_line);
            assert!(heading.line < section.start_line + section.line_count);
        }
    }

    #[test]
    fn sections_cover_the_source_and_have_height_estimates() {
        let mut source = String::new();
        for index in 0..2000 {
            source.push_str(&format!(
                "paragraph {index} {}\n\n",
                "word ".repeat(index % 40)
            ));
        }
        let chunked = ChunkedMarkdown::build(Arc::from(source.clone()));
        assert!(chunked.sections().len() > 1);
        let mut cursor = 0usize;
        for section in chunked.sections() {
            assert_eq!(section.byte_range.start, cursor);
            assert!(section.estimated_lines >= 1);
            cursor = section.byte_range.end;
        }
        assert_eq!(cursor, source.len());
        assert_eq!(chunked.source().len(), source.len());
        // Every heading maps to the section whose lines contain it.
        let first = &chunked.sections()[0];
        assert_eq!(chunked.section_at_byte(first.byte_range.start), Some(0));
    }

    #[test]
    fn find_heading_accepts_github_slug_and_hash_prefix() {
        let chunked = ChunkedMarkdown::build(Arc::from("# Hello World\n\ntext\n"));
        assert!(chunked.find_heading("#hello-world").is_some());
        assert!(chunked.find_heading("hello-world").is_some());
        assert!(chunked.find_heading("missing").is_none());
    }

    #[test]
    fn inline_code_line_does_not_open_a_fence() {
        // A line that is itself an inline code span must not be treated as a
        // fence opener (its info string contains a backtick).
        let mut source = String::from("```inline```\n\n");
        for index in 0..40 {
            source.push_str(&format!("## Heading {index}\n\nparagraph {index}\n\n"));
        }
        let chunked = ChunkedMarkdown::build(Arc::from(source.clone()));
        assert!(
            chunked.headings().len() >= 40,
            "headings after an inline-code line must be scanned: {:?}",
            chunked.headings().len()
        );
        // The document must still split at blank lines (a real fence would
        // suppress every boundary once opened).
        let sections = split_sections(&source, 512);
        assert!(sections.len() > 1);
        assert_covers(&source, &sections);
    }

    #[test]
    fn closing_fence_must_be_alone_on_the_line() {
        // ```rust is an opening fence, not a close for the ``` above; nesting
        // must not end the outer fence early.
        let source = "````md\n```rust\nfn main() {}\n```\n````\n\n# Outside\n";
        let chunked = ChunkedMarkdown::build(Arc::from(source));
        let texts: Vec<&str> = chunked.headings().iter().map(|h| h.text.as_str()).collect();
        assert_eq!(texts, vec!["Outside"]);
    }

    #[test]
    fn prose_details_mention_does_not_block_splitting() {
        // An inline-code mention of <details> with no close tag must not make
        // the rest of the file one unsplittable section.
        let mut source = String::from("Use `<details>` for disclosures.\n\n");
        for index in 0..200 {
            source.push_str(&format!("paragraph {index} with enough words to grow\n\n"));
        }
        let sections = split_sections(&source, 512);
        assert!(
            sections.len() > 1,
            "a prose <details> mention must not suppress boundaries"
        );
        assert_covers(&source, &sections);
    }

    #[test]
    fn commented_out_details_and_inline_comment_do_not_block_structure() {
        let mut source = String::from("<!-- <details> -->\n\nUse `<!--` inline.\n\n");
        for index in 0..60 {
            source.push_str(&format!("## Heading {index}\n\nparagraph {index}\n\n"));
        }
        let chunked = ChunkedMarkdown::build(Arc::from(source.clone()));
        assert!(
            chunked.headings().len() >= 60,
            "inline comments hid the headings: {}",
            chunked.headings().len()
        );
        let sections = split_sections(&source, 512);
        assert!(
            sections.len() > 1,
            "a commented-out <details> must not suppress boundaries"
        );
        assert_covers(&source, &sections);
    }

    #[test]
    fn huge_unterminated_construct_is_force_split() {
        // An unclosed fence longer than MAX_SECTION_BYTES must be split so no
        // single section can produce a multi-megabyte AST.
        let mut source = String::from("```\n");
        let line = "x".repeat(120);
        while source.len() < MAX_SECTION_BYTES + 64 * 1024 {
            source.push_str(&line);
            source.push('\n');
        }
        let sections = split_sections(&source, TARGET_SECTION_BYTES);
        assert!(sections.len() > 1, "unterminated fence must be force-split");
        assert_covers(&source, &sections);
        for section in &sections {
            // Allow one over-long line beyond the cap.
            assert!(
                section.byte_range.len() <= MAX_SECTION_BYTES + 1024,
                "section exceeded the hard cap: {}",
                section.byte_range.len()
            );
        }
    }
}
