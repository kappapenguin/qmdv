//! Unit tests for [crate::doc].

use super::{
    AlertKind, Align, Block, BlockKind, Document, Inline, flatten_text, toggle_task_checkbox,
    toggle_task_checkbox_bytes,
};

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
        BlockKind::Heading {
            level,
            inlines,
            slug,
        } => {
            assert_eq!(*level, 1);
            assert_eq!(inlines, &[Inline::Text("A".into())]);
            assert_eq!(slug, "a");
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
    assert_eq!(doc_blocks[1].end_line, 3);
}

#[test]
fn heading_slug_handles_japanese_and_punctuation() {
    let kinds = blocks("## Hello, World! 日本語\n");
    match &kinds[0] {
        BlockKind::Heading { slug, .. } => assert_eq!(slug, "hello-world-日本語"),
        other => panic!("expected heading, got {other:?}"),
    }
}

#[test]
fn multi_line_block_end_line_is_inclusive() {
    let doc = parse("one\ntwo\nthree\n");
    assert_eq!(doc.blocks.len(), 1);
    assert_eq!(doc.blocks[0].start_line, 1);
    assert_eq!(doc.blocks[0].end_line, 3);

    let doc = parse("> a\n>\n> b\n");
    let quote = &doc.blocks[0];
    assert_eq!(quote.start_line, 1);
    assert_eq!(quote.end_line, 3);
    match &quote.kind {
        BlockKind::Quote { blocks, .. } => {
            assert_eq!(blocks[0].start_line, 1);
            assert_eq!(blocks[0].end_line, 1);
            assert_eq!(blocks[1].start_line, 3);
            assert_eq!(blocks[1].end_line, 3);
        }
        other => panic!("expected quote, got {other:?}"),
    }
}

#[test]
fn parses_paragraph_inlines() {
    let kinds = blocks("plain **bold** *em* `code` [link](https://x)");
    match &kinds[0] {
        BlockKind::Paragraph { inlines, .. } => assert_eq!(inlines.len(), 8),
        other => panic!("expected paragraph, got {other:?}"),
    }
}

#[test]
fn parses_strikethrough() {
    let kinds = blocks("~~gone~~");
    match &kinds[0] {
        BlockKind::Paragraph { inlines, .. } => {
            assert!(matches!(inlines[0], Inline::Strikethrough(_)));
        }
        other => panic!("expected paragraph, got {other:?}"),
    }
}

#[test]
fn parses_link_title() {
    let kinds = blocks("[link](https://x \"the title\")");
    match &kinds[0] {
        BlockKind::Paragraph { inlines, .. } => match &inlines[0] {
            Inline::Link(link) => {
                assert_eq!(&*link.url, "https://x");
                assert_eq!(&*link.title, "the title");
            }
            other => panic!("expected link, got {other:?}"),
        },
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
        BlockKind::Quote { kind, blocks } => {
            assert_eq!(*kind, AlertKind::Plain);
            assert_eq!(blocks.len(), 1);
            assert!(matches!(blocks[0].kind, BlockKind::Paragraph { .. }));
        }
        other => panic!("expected quote, got {other:?}"),
    }
}

#[test]
fn parses_github_alert_quote() {
    let kinds = blocks("> [!WARNING]\n> careful\n");
    match &kinds[0] {
        BlockKind::Quote { kind, .. } => assert_eq!(*kind, AlertKind::Warning),
        other => panic!("expected quote, got {other:?}"),
    }
}

#[test]
fn parses_code_block_with_lang() {
    let kinds = blocks("```rust\nfn main() {}\n```\n");
    match &kinds[0] {
        BlockKind::CodeBlock {
            lang,
            filename,
            text,
        } => {
            assert_eq!(lang, "rust");
            assert_eq!(*filename, None);
            assert_eq!(text, "fn main() {}\n");
        }
        other => panic!("expected code block, got {other:?}"),
    }
}

#[test]
fn parses_code_fence_info_forms() {
    let cases: &[(&str, (&str, Option<&str>))] = &[
        ("rust", ("rust", None)),
        ("rust:src/main.rs", ("rust", Some("src/main.rs"))),
        (":Makefile", ("", Some("Makefile"))),
        ("ts title=\"app.ts\"", ("ts", Some("app.ts"))),
        ("ts filename=\"app.ts\"", ("ts", Some("app.ts"))),
        ("ts file=\"app.ts\"", ("ts", Some("app.ts"))),
        ("ts name=\"app.ts\"", ("ts", Some("app.ts"))),
        ("js [config.js]", ("js", Some("config.js"))),
        ("[Makefile]", ("", Some("Makefile"))),
        ("ts title='app.ts'", ("ts", Some("app.ts"))),
        ("", ("", None)),
    ];
    for (info, expected) in cases {
        let actual = super::parse_code_fence_info(info);
        assert_eq!(actual.0, expected.0, "lang for {info:?}");
        assert_eq!(actual.1.as_deref(), expected.1, "filename for {info:?}");
    }
}

#[test]
fn fenced_code_block_keeps_its_filename() {
    let kinds = blocks("```rust:src/main.rs\nfn main() {}\n```\n");
    match &kinds[0] {
        BlockKind::CodeBlock {
            lang,
            filename,
            text,
        } => {
            assert_eq!(lang, "rust");
            assert_eq!(filename.as_deref(), Some("src/main.rs"));
            assert_eq!(text, "fn main() {}\n");
        }
        other => panic!("expected code block, got {other:?}"),
    }
}

#[test]
fn code_block_text_finds_nested_blocks() {
    let doc = parse(
        "- item\n\n  ```rust\n  fn listed() {}\n  ```\n\n> ```js\n> const quoted = 1;\n> ```\n",
    );
    let ids = code_block_ids(&doc.blocks);
    assert_eq!(ids.len(), 2, "nested code blocks missing: {ids:?}");
    assert_eq!(doc.code_block_text(ids[0]), Some("fn listed() {}\n"));
    assert_eq!(doc.code_block_text(ids[1]), Some("const quoted = 1;\n"));
    assert_eq!(doc.code_block_text(usize::MAX), None);
    // A block id that is not a code block yields no text.
    assert_eq!(doc.code_block_text(doc.blocks[0].id), None);
}

fn code_block_ids(blocks: &[Block]) -> Vec<usize> {
    fn walk(blocks: &[Block], out: &mut Vec<usize>) {
        for block in blocks {
            if matches!(block.kind, BlockKind::CodeBlock { .. }) {
                out.push(block.id);
            }
            match &block.kind {
                BlockKind::List { items, .. } => {
                    for item in items {
                        walk(&item.blocks, out);
                    }
                }
                BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                    walk(blocks, out);
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(blocks, &mut out);
    out
}

#[test]
fn parses_rule_and_raw_html() {
    // HTML block types we do not interpret are preserved verbatim.
    let kinds = blocks("---\n\n<table><tr><td>hi</td></tr></table>\n");
    assert!(matches!(kinds[0], BlockKind::Rule));
    assert!(matches!(kinds[1], BlockKind::RawHtml { .. }));
}

#[test]
fn preserves_table_structure() {
    let kinds = blocks("| a | b |\n| - | - |\n| 1 | 2 |\n");
    match &kinds[0] {
        BlockKind::Table { header, rows, .. } => {
            assert_eq!(header.len(), 1);
            assert_eq!(header[0].len(), 2);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].len(), 2);
        }
        other => panic!("expected table, got {other:?}"),
    }
}

#[test]
fn parses_image_alt() {
    let kinds = blocks("![alt text](img.png)");
    match &kinds[0] {
        BlockKind::Paragraph { inlines, .. } => {
            assert!(matches!(&inlines[0], Inline::Image(image) if &*image.alt == "alt text"));
        }
        other => panic!("expected paragraph, got {other:?}"),
    }
}

// --- Regression tests for tight-list inline content (no Paragraph tag) ---

fn first_item_inlines(md: &str) -> Vec<Inline> {
    let kinds = blocks(md);
    match &kinds[0] {
        BlockKind::List { items, .. } => match &items[0].blocks[0].kind {
            BlockKind::Paragraph { inlines, .. } => inlines.clone(),
            other => panic!("expected paragraph in item, got {other:?}"),
        },
        other => panic!("expected list, got {other:?}"),
    }
}

#[test]
fn tight_list_item_with_bold_does_not_panic() {
    let inlines = first_item_inlines("- **bold**\n");
    assert_eq!(inlines.len(), 1);
    match &inlines[0] {
        Inline::Strong(children) => {
            assert_eq!(children.as_ref(), &[Inline::Text("bold".into())]);
        }
        other => panic!("expected strong, got {other:?}"),
    }
}

#[test]
fn tight_list_item_with_link_does_not_panic() {
    let inlines = first_item_inlines("- [link](https://example.com)\n");
    assert_eq!(inlines.len(), 1);
    match &inlines[0] {
        Inline::Link(link) => {
            assert_eq!(&*link.url, "https://example.com");
            assert_eq!(link.children.as_ref(), &[Inline::Text("link".into())]);
        }
        other => panic!("expected link, got {other:?}"),
    }
}

#[test]
fn tight_ordered_list_item_with_emphasis_does_not_panic() {
    let inlines = first_item_inlines("1. *em*\n");
    assert_eq!(inlines.len(), 1);
    assert!(matches!(&inlines[0], Inline::Emphasis(_)));
}

#[test]
fn empty_document_parses_to_no_blocks() {
    assert!(parse("").blocks.is_empty());
}

// --- Phase 3b: footnotes, slugs, outline, alerts ---

fn paragraph_inlines(kind: &BlockKind) -> &[Inline] {
    match kind {
        BlockKind::Paragraph { inlines, .. } => inlines,
        other => panic!("expected paragraph, got {other:?}"),
    }
}

#[test]
fn parses_footnote_reference_and_definition() {
    let doc = parse("text[^note]\n\n[^note]: the definition\n");
    let inlines = paragraph_inlines(&doc.blocks[0].kind);
    assert!(matches!(
        &inlines[1],
        Inline::FootnoteReference(reference) if reference.number == 1
    ));
    assert_eq!(doc.footnotes.len(), 1);
    assert_eq!(doc.footnotes[0].name, "note");
    assert_eq!(doc.footnotes[0].number, 1);
    assert!(matches!(
        doc.footnotes[0].blocks[0].kind,
        BlockKind::Paragraph { .. }
    ));

    // The definitions are rendered at the end as a "脚注" section + list.
    let heading = doc
        .blocks
        .iter()
        .position(|block| matches!(&block.kind, BlockKind::Heading { slug, .. } if slug == "脚注"))
        .expect("footnote heading");
    let list_index = doc.footnote_index(1).expect("footnote target");
    assert_eq!(list_index, heading + 1);
    match &doc.blocks[list_index].kind {
        BlockKind::List { ordered, start, .. } => {
            assert!(ordered);
            assert_eq!(*start, 1);
        }
        other => panic!("expected footnote list, got {other:?}"),
    }
}

#[test]
fn footnote_definition_blocks_release_capacity_slack() {
    // The definition is kept in `Document::footnotes` and cloned into the
    // appended "脚注" section; both copies must be compacted.
    let doc = parse("text[^note]\n\n[^note]: the definition\n");
    assert_eq!(doc.footnotes.len(), 1);
    let blocks = &doc.footnotes[0].blocks;
    assert_eq!(blocks.len(), 1);
    assert_eq!(
        blocks.capacity(),
        blocks.len(),
        "footnote definition Vec capacity must be shrunk"
    );
    assert_eq!(
        doc.footnotes.capacity(),
        doc.footnotes.len(),
        "footnote collection capacity must be shrunk"
    );
}

#[test]
fn footnote_numbers_follow_reference_order() {
    let doc = parse("first[^b] second[^a]\n\n[^a]: A\n[^b]: B\n");
    let numbers: Vec<usize> = doc.footnotes.iter().map(|def| def.number).collect();
    assert_eq!(numbers, vec![1, 2]);
    assert_eq!(doc.footnotes[0].name, "b");
    assert_eq!(doc.footnotes[1].name, "a");
    // Repeated references keep the first number.
    let doc = parse("a[^x] b[^x]\n\n[^x]: X\n");
    for block in &doc.blocks {
        if let BlockKind::Paragraph { inlines, .. } = &block.kind {
            for inline in inlines {
                if let Inline::FootnoteReference(reference) = inline {
                    assert_eq!(reference.number, 1);
                }
            }
        }
    }
}

#[test]
fn duplicate_heading_slugs_get_numeric_suffixes() {
    let kinds = blocks("# Intro\n\n## Intro\n\n### Intro\n");
    let slugs: Vec<String> = kinds
        .iter()
        .filter_map(|kind| match kind {
            BlockKind::Heading { slug, .. } => Some(slug.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(slugs, vec!["intro", "intro-1", "intro-2"]);
}

#[test]
fn outline_lists_levels_text_and_slugs() {
    let doc = parse("# Title\n\ntext\n\n## 日本語の節\n\n### Deep\n");
    let outline = doc.outline();
    assert_eq!(outline.len(), 3);
    assert_eq!(outline[0].level, 1);
    assert_eq!(outline[0].text, "Title");
    assert_eq!(outline[0].slug, "title");
    assert_eq!(outline[1].level, 2);
    assert_eq!(outline[1].text, "日本語の節");
    assert_eq!(outline[1].slug, "日本語の節");
    assert_eq!(outline[1].block, 2);
    assert_eq!(outline[2].level, 3);
}

#[test]
fn find_heading_accepts_hash_and_normalized_slugs() {
    let doc = parse("# Hello, World!\n");
    assert_eq!(doc.find_heading("#hello-world"), Some(0));
    assert_eq!(doc.find_heading("Hello World"), Some(0));
    assert_eq!(doc.find_heading("#missing"), None);
}

#[test]
fn alert_kinds_are_case_insensitive_and_first_line_only() {
    for (text, expected) in [
        ("> [!note]\n> body\n", AlertKind::Note),
        ("> [!Note]\n> body\n", AlertKind::Note),
        ("> [!TIP]\n> body\n", AlertKind::Tip),
        ("> [!Important]\n> body\n", AlertKind::Important),
        ("> [!WARNING]\n> body\n", AlertKind::Warning),
        ("> [!caution]\n> body\n", AlertKind::Caution),
    ] {
        let kinds = blocks(text);
        match &kinds[0] {
            BlockKind::Quote { kind, .. } => assert_eq!(*kind, expected, "{text:?}"),
            other => panic!("expected quote, got {other:?}"),
        }
    }
    // A marker that is not on the first line stays a plain quote.
    let kinds = blocks("> body\n> [!NOTE]\n");
    match &kinds[0] {
        BlockKind::Quote { kind, .. } => assert_eq!(*kind, AlertKind::Plain),
        other => panic!("expected quote, got {other:?}"),
    }
}

// --- Phase 3b-2: GitHub-compatible HTML ----------------------------

#[test]
fn parses_details_open_closed_and_nested() {
    let md = "<details>\n<summary>Outer</summary>\n\nouter **body**\n\n\
              <details open>\n<summary>Inner</summary>\n\ninner body\n\n</details>\n\n</details>\n";
    let doc = parse(md);
    let details = doc
        .blocks
        .iter()
        .find_map(|block| match &block.kind {
            BlockKind::Details {
                summary,
                blocks,
                open,
            } => Some((summary, blocks, *open)),
            _ => None,
        })
        .expect("outer details");
    assert!(!details.2, "details without `open` starts closed");
    assert_eq!(flatten_text(details.0), "Outer");
    assert!(details.1.iter().any(|block| matches!(
        &block.kind,
        BlockKind::Paragraph { inlines, .. } if flatten_text(inlines).contains("outer body")
    )));
    let nested = details.1.iter().find_map(|block| match &block.kind {
        BlockKind::Details { open, blocks, .. } => Some((*open, blocks)),
        _ => None,
    });
    let (nested_open, nested_blocks) = nested.expect("nested details");
    assert!(nested_open);
    assert!(nested_blocks.iter().any(|block| matches!(
        &block.kind,
        BlockKind::Paragraph { inlines, .. } if flatten_text(inlines).contains("inner body")
    )));
}

#[test]
fn details_state_toggles_by_block_id() {
    let mut doc = parse("<details>\n<summary>S</summary>\n\nbody\n\n</details>\n");
    let id = doc
        .blocks
        .iter()
        .find_map(|block| match &block.kind {
            BlockKind::Details { .. } => Some(block.id),
            _ => None,
        })
        .expect("details id");
    assert_eq!(doc.toggle_details(id), Some(true));
    assert_eq!(doc.toggle_details(id), Some(false));
    assert_eq!(doc.toggle_details(9999), None);
}

#[test]
fn maps_inline_html_to_renderer_styles() {
    let doc = parse(
        "a <b>B</b> <i>I</i> <s>S</s> <kbd>K</kbd> E<sup>2</sup> H<sub>2</sub>O<br>x \
         <a href=\"https://example.com/a\">L</a>\n",
    );
    let inlines = paragraph_inlines(&doc.blocks[0].kind);
    assert!(
        inlines
            .iter()
            .any(|inline| matches!(inline, Inline::Strong(_)))
    );
    assert!(
        inlines
            .iter()
            .any(|inline| matches!(inline, Inline::Emphasis(_)))
    );
    assert!(
        inlines
            .iter()
            .any(|inline| matches!(inline, Inline::Strikethrough(_)))
    );
    assert!(
        inlines
            .iter()
            .any(|inline| matches!(inline, Inline::Kbd(_)))
    );
    assert!(
        inlines
            .iter()
            .any(|inline| matches!(inline, Inline::Superscript(_)))
    );
    assert!(
        inlines
            .iter()
            .any(|inline| matches!(inline, Inline::Subscript(_)))
    );
    assert!(
        inlines
            .iter()
            .any(|inline| matches!(inline, Inline::HardBreak))
    );
    assert!(inlines.iter().any(|inline| matches!(
        inline,
        Inline::Link(link) if &*link.url == "https://example.com/a"
    )));
}

#[test]
fn hidden_html_content_is_not_rendered() {
    let doc = parse("before<script>alert('x')</script><style>p{}</style>after\n");
    let text = flatten_text(paragraph_inlines(&doc.blocks[0].kind));
    assert!(text.contains("before"));
    assert!(text.contains("after"));
    assert!(!text.contains("alert"), "script body leaked: {text}");
    assert!(!text.contains("display"), "style body leaked: {text}");
}

#[test]
fn html_alignment_wrappers_align_paragraphs() {
    let doc = parse(
        "<p align=\"center\">centered</p>\n\n<center>middle</center>\n\n\
         <div align=\"right\">\n\nright side\n\n</div>\n",
    );
    let aligns: Vec<Align> = doc
        .blocks
        .iter()
        .filter_map(|block| match &block.kind {
            BlockKind::Paragraph { align, .. } => Some(*align),
            _ => None,
        })
        .collect();
    assert!(aligns.contains(&Align::Center));
    assert!(aligns.contains(&Align::Right));
}

#[test]
fn unclosed_inline_html_never_panics_or_drops_text() {
    let doc = parse("<b>unclosed **x**\n");
    let text: String = doc
        .blocks
        .iter()
        .filter_map(|block| match &block.kind {
            BlockKind::Paragraph { inlines, .. } => Some(flatten_text(inlines)),
            BlockKind::RawHtml { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(text.contains("unclosed"), "content lost: {text:?}");
    assert!(text.contains("x"), "content lost: {text:?}");
    // Unknown tags are kept visible as text.
    let doc = parse("<marquee>hello</marquee>\n");
    let text: String = doc
        .blocks
        .iter()
        .filter_map(|block| match &block.kind {
            BlockKind::Paragraph { inlines, .. } => Some(flatten_text(inlines)),
            BlockKind::RawHtml { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(text.contains("marquee"));
    assert!(text.contains("hello"));
}

#[test]
fn sample4_fixture_parses_all_html_without_recursion() {
    let markdown = include_str!("../../../../fixtures/sample4.md");
    let doc = Document::parse(markdown);
    fn count(block: &Block, details: &mut usize, images: &mut usize, kbd: &mut usize) {
        match &block.kind {
            BlockKind::Details {
                summary, blocks, ..
            } => {
                *details += 1;
                let _ = summary;
                for child in blocks {
                    count(child, details, images, kbd);
                }
            }
            BlockKind::Paragraph { inlines, .. } | BlockKind::Heading { inlines, .. } => {
                fn walk_inline(inline: &Inline, images: &mut usize, kbd: &mut usize) {
                    match inline {
                        Inline::Image(_) => *images += 1,
                        Inline::Kbd(_) => *kbd += 1,
                        Inline::Strong(c)
                        | Inline::Emphasis(c)
                        | Inline::Strikethrough(c)
                        | Inline::Superscript(c)
                        | Inline::Subscript(c) => {
                            for child in c {
                                walk_inline(child, images, kbd);
                            }
                        }
                        Inline::Link(link) => {
                            for child in &link.children {
                                walk_inline(child, images, kbd);
                            }
                        }
                        _ => {}
                    }
                }
                for inline in inlines {
                    walk_inline(inline, images, kbd);
                }
            }
            BlockKind::List { items, .. } => {
                for item in items {
                    for child in &item.blocks {
                        count(child, details, images, kbd);
                    }
                }
            }
            BlockKind::Quote { blocks, .. } => {
                for child in blocks {
                    count(child, details, images, kbd);
                }
            }
            _ => {}
        }
    }
    let (mut details, mut images, mut kbd) = (0, 0, 0);
    for block in &doc.blocks {
        count(block, &mut details, &mut images, &mut kbd);
    }
    assert!(details >= 3, "details not parsed: {details}");
    assert!(images >= 5, "images not parsed: {images}");
    assert!(kbd >= 3, "kbd not parsed: {kbd}");
}

fn all_text(blocks: &[Block]) -> String {
    fn walk(blocks: &[Block], out: &mut String) {
        for block in blocks {
            match &block.kind {
                BlockKind::Paragraph { inlines, .. } | BlockKind::Heading { inlines, .. } => {
                    out.push_str(&flatten_text(inlines));
                    out.push('\n');
                }
                BlockKind::List { items, .. } => {
                    for item in items {
                        walk(&item.blocks, out);
                    }
                }
                BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                    walk(blocks, out);
                }
                BlockKind::CodeBlock { text, .. }
                | BlockKind::MathBlock { tex: text }
                | BlockKind::Mermaid { source: text }
                | BlockKind::RawHtml { text } => {
                    out.push_str(text);
                    out.push('\n');
                }
                BlockKind::Table { header, rows, .. } => {
                    for row in header.iter().chain(rows) {
                        for cell in row {
                            out.push_str(&flatten_text(cell));
                            out.push('\n');
                        }
                    }
                }
                BlockKind::Rule => {}
            }
        }
    }
    let mut out = String::new();
    walk(blocks, &mut out);
    out
}

fn has_details(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| match &block.kind {
        BlockKind::Details { .. } => true,
        BlockKind::List { items, .. } => items.iter().any(|item| has_details(&item.blocks)),
        BlockKind::Quote { blocks, .. } => has_details(blocks),
        _ => false,
    })
}

#[test]
fn html_imports_keep_block_ids_unique_and_dense() {
    let doc = parse("<details>\n<summary>S</summary>\n\n- item\n- item2\n\n</details>\n\nafter\n");
    let mut ids = Vec::new();
    fn walk(block: &Block, ids: &mut Vec<usize>) {
        ids.push(block.id);
        match &block.kind {
            BlockKind::List { items, .. } => {
                for item in items {
                    for child in &item.blocks {
                        walk(child, ids);
                    }
                }
            }
            BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                for child in blocks {
                    walk(child, ids);
                }
            }
            _ => {}
        }
    }
    for block in &doc.blocks {
        walk(block, &mut ids);
    }
    ids.sort_unstable();
    assert_eq!(ids, (0..ids.len()).collect::<Vec<_>>());
}

// --- Phase 3.5a: malformed HTML regressions ---------------------------

#[test]
fn stray_details_close_tags_do_not_break_containers() {
    for md in [
        "> </details>\n",
        "- </details>\n",
        "> before\n>\n> </details>\n>\n> after\n",
        "- a\n- </details>\n- b\n",
        "1. </details>\n2. second\n",
    ] {
        let doc = parse(md);
        assert!(!doc.blocks.is_empty(), "{md:?} lost every block");
        let text = all_text(&doc.blocks);
        if md.contains("after") {
            assert!(text.contains("after"), "{md:?} lost content: {text:?}");
        }
    }
}

#[test]
fn unclosed_details_inside_containers_is_closed_safely() {
    for (md, needle) in [
        (
            "> <details>\n> <summary>S</summary>\n>\n> quoted body\n",
            "quoted body",
        ),
        (
            "- <details>\n  <summary>S</summary>\n\n  list body\n",
            "list body",
        ),
        (
            "Body[^1]\n\n[^1]: <details>\n    <summary>S</summary>\n\n    note body\n",
            "note body",
        ),
    ] {
        let doc = parse(md);
        let text = all_text(&doc.blocks);
        assert!(text.contains(needle), "{md:?} lost content: {text:?}");
        assert!(has_details(&doc.blocks), "{md:?} lost the details block");
    }
}

#[test]
fn deeply_nested_div_wrappers_stop_at_the_depth_limit() {
    let depth = 100;
    let mut md = String::new();
    for _ in 0..depth {
        md.push_str("<div>\n");
    }
    md.push_str("deep body\n");
    for _ in 0..depth {
        md.push_str("</div>\n");
    }
    md.push_str("\nafter paragraph\n");

    // Must return without exhausting the stack; content beyond the depth
    // limit may be dropped (documented safe-side behaviour), but the text
    // after the raw HTML block must survive.
    let doc = parse(&md);
    let text = all_text(&doc.blocks);
    assert!(
        text.contains("after paragraph"),
        "lost trailing text: {text:?}"
    );
}

#[test]
fn void_hidden_tags_do_not_hide_the_rest_of_the_paragraph() {
    for md in [
        "prefix <meta charset=\"utf-8\">visible text\n",
        "prefix <link rel=\"stylesheet\" href=\"a.css\">after link\n",
        "prefix <base href=\"/\">after base\n",
        "prefix <embed src=\"x.swf\">after embed\n",
        "prefix <script src=\"x.js\" />after script\n",
    ] {
        let doc = parse(md);
        let text = all_text(&doc.blocks);
        assert!(
            text.contains("after") || text.contains("visible"),
            "{md:?} lost the following text: {text:?}"
        );
    }
}

#[test]
fn hidden_tags_resume_text_after_their_close_tag() {
    let doc = parse("<script>x</script>y\n");
    let text = all_text(&doc.blocks);
    assert!(text.contains('y'), "text after </script> lost: {text:?}");
    assert!(!text.contains('x'), "script body leaked: {text:?}");

    let doc = parse("prefix <style>p{}</style>tail\n");
    let text = all_text(&doc.blocks);
    assert!(text.contains("tail"), "text after </style> lost: {text:?}");
    assert!(!text.contains("p{}"), "style body leaked: {text:?}");
}

#[test]
fn unclosed_hidden_tag_safely_hides_the_rest() {
    let doc = parse("before\n\n<script>\nalert(1)\n");
    let text = all_text(&doc.blocks);
    assert!(text.contains("before"), "content lost: {text:?}");
    assert!(!text.contains("alert"), "script body leaked: {text:?}");
}

#[test]
fn unclosed_inline_html_is_closed_at_the_block_boundary() {
    // The `<b>` of the first paragraph must not swallow the second one.
    let doc = parse("<b>foo\n\nbar\n");
    let text = all_text(&doc.blocks);
    assert!(text.contains("foo"), "first paragraph lost: {text:?}");
    assert!(text.contains("bar"), "second paragraph lost: {text:?}");
    let blocks = &doc.blocks;
    assert_eq!(blocks.len(), 2, "inline HTML merged two blocks: {text:?}");
    match &blocks[0].kind {
        BlockKind::Paragraph { inlines, .. } => match &inlines[0] {
            Inline::Strong(children) => assert_eq!(flatten_text(children), "foo"),
            other => panic!("expected bold foo, got {other:?}"),
        },
        other => panic!("expected paragraph, got {other:?}"),
    }
    match &blocks[1].kind {
        BlockKind::Paragraph { inlines, .. } => match &inlines[0] {
            Inline::Text(text) => assert_eq!(&**text, "bar"),
            other => panic!("expected plain bar, got {other:?}"),
        },
        other => panic!("expected paragraph, got {other:?}"),
    }
}

#[test]
fn unclosed_inline_html_in_a_table_cell_does_not_escape_the_cell() {
    let doc = parse("| a | b |\n| - | - |\n| <b>x | y |\n\nafter\n");
    let text = all_text(&doc.blocks);
    assert!(text.contains('x'), "cell text lost: {text:?}");
    assert!(text.contains('y'), "second cell lost: {text:?}");
    assert!(text.contains("after"), "following paragraph lost: {text:?}");
    // `after` is a separate paragraph block, not part of the table.
    assert!(doc.blocks.iter().any(|block| matches!(
        &block.kind,
        BlockKind::Paragraph { inlines, .. }
            if flatten_text(inlines).contains("after")
    )));
    // The bold run stops inside its cell: `y` stays plain.
    let table = doc
        .blocks
        .iter()
        .find_map(|block| match &block.kind {
            BlockKind::Table { header, rows, .. } => Some((header, rows)),
            _ => None,
        })
        .expect("table");
    let body = &table.1[0];
    assert_eq!(flatten_text(&body[0]), "x");
    assert_eq!(flatten_text(&body[1]), "y");
    assert!(matches!(body[0][0], Inline::Strong(_)));
    assert!(matches!(body[1][0], Inline::Text(_)));
}

#[test]
fn nested_details_and_divs_keep_the_content_after_the_inner_close() {
    // Both inner and outer details content must survive.
    let doc = parse(
        "<details>\n<summary>outer</summary>\n\n<details>\n<summary>inner</summary>\n\ninner body\n\n</details>\n\nouter tail\n\n</details>\n\nlast\n",
    );
    let text = all_text(&doc.blocks);
    assert!(text.contains("outer"), "outer summary lost: {text:?}");
    assert!(text.contains("inner body"), "inner body lost: {text:?}");
    assert!(text.contains("outer tail"), "outer tail lost: {text:?}");
    assert!(text.contains("last"), "text after details lost: {text:?}");
    // Still one outer <details> block, and it is not cut at the inner close.
    let outer = doc
        .blocks
        .iter()
        .find_map(|block| match &block.kind {
            BlockKind::Details { blocks, .. } => Some(blocks),
            _ => None,
        })
        .expect("outer details");
    assert!(has_details(outer), "nested details missing: {text:?}");

    // Same for nested divs: the outer `</div>` must be matched by depth.
    let doc = parse(
        "<div align=\"center\">\nouter start\n\n<div>\ninner body\n</div>\n\nouter end\n</div>\n\nafter\n",
    );
    let text = all_text(&doc.blocks);
    assert!(text.contains("outer start"), "outer start lost: {text:?}");
    assert!(text.contains("inner body"), "inner body lost: {text:?}");
    assert!(text.contains("outer end"), "outer end lost: {text:?}");
    assert!(text.contains("after"), "following text lost: {text:?}");
}

#[test]
fn math_inline_and_display_are_parsed() {
    let doc = parse("Euler: $e^{i\\pi} + 1 = 0$.\n");
    let paragraph = paragraph_inlines(&doc.blocks[0].kind);
    let math = paragraph
        .iter()
        .find_map(|inline| match inline {
            Inline::Math(math) => Some((math.display, math.tex.clone())),
            _ => None,
        })
        .expect("inline math");
    assert!(!math.0);
    assert!(math.1.contains("e^{i\\pi}"));

    let doc = parse("$$\n\\frac{1}{2} + \\sqrt{2}\n$$\n");
    let math = doc
        .blocks
        .iter()
        .find_map(|block| match &block.kind {
            BlockKind::Paragraph { inlines, .. } => {
                inlines.iter().find_map(|inline| match inline {
                    Inline::Math(math) => Some((math.display, math.tex.clone())),
                    _ => None,
                })
            }
            _ => None,
        })
        .expect("display math");
    assert!(math.0, "$$…$$ must be display math");
    assert!(math.1.contains("\\frac"), "tex lost: {math:?}");
    // Multi-line display math keeps the newline inside the TeX source.
    assert!(math.1.contains('\n'), "newlines lost: {math:?}");
}

#[test]
fn escaped_dollar_is_not_math() {
    let doc = parse("price \\$5 and \\$10\n");
    let paragraph = paragraph_inlines(&doc.blocks[0].kind);
    assert!(
        !paragraph
            .iter()
            .any(|inline| matches!(inline, Inline::Math(_))),
        "escaped dollar became math: {paragraph:?}"
    );
    assert_eq!(flatten_text(paragraph), "price $5 and $10");
}

#[test]
fn math_fences_become_math_blocks() {
    let doc = parse(
        "```math\n\\sum_{i=0}^{n} i\n```\n\n```latex\nx^2\n```\n\n```rust\nfn main() {}\n```\n",
    );
    let math_blocks: Vec<&str> = doc
        .blocks
        .iter()
        .filter_map(|block| match &block.kind {
            BlockKind::MathBlock { tex } => Some(tex.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(math_blocks.len(), 2, "math fences missing: {math_blocks:?}");
    assert!(math_blocks[0].contains("\\sum"));
    assert!(math_blocks[1].contains("x^2"));
    assert!(
        doc.blocks.iter().any(
            |block| matches!(&block.kind, BlockKind::CodeBlock { lang, .. } if lang == "rust")
        )
    );
}

#[test]
fn special_fences_with_filenames_keep_their_kind() {
    let doc = parse(
        "```math:formula.tex\nx^2\n```\n\n```mermaid:diagram.mmd\nflowchart TD\nA --> B\n```\n",
    );
    assert!(
        doc.blocks
            .iter()
            .any(|block| matches!(&block.kind, BlockKind::MathBlock { tex } if tex == "x^2\n")),
        "math fence with a filename was not a MathBlock: {:?}",
        doc.blocks
    );
    assert!(
        doc.blocks.iter().any(
            |block| matches!(&block.kind, BlockKind::Mermaid { source } if source.contains("flowchart TD"))
        ),
        "mermaid fence with a filename was not a Mermaid block: {:?}",
        doc.blocks
    );
}

#[test]
fn math_text_is_included_in_the_search_projection() {
    let doc = parse("before $x^2$ after\n\n```math\n\\alpha\n```\n");
    let index = crate::search::text_index(&doc);
    assert!(index.text.contains("x^2"), "inline math missing");
    assert!(index.text.contains("\\alpha"), "fence math missing");
}

#[test]
fn mermaid_fences_become_mermaid_blocks() {
    let source = "```mermaid\nflowchart TD\nA --> B\n```\n\n```Mermaid\npie title x\n\"a\": 1\n```\n\n```rust\nfn main() {}\n```\n";
    let doc = parse(source);
    let diagrams: Vec<&str> = doc
        .blocks
        .iter()
        .filter_map(|block| match &block.kind {
            BlockKind::Mermaid { source } => Some(source.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(diagrams.len(), 2, "mermaid fences missing: {diagrams:?}");
    assert!(diagrams[0].contains("flowchart TD"));
    assert!(diagrams[1].contains("pie title"));
    assert!(
        doc.blocks.iter().any(
            |block| matches!(&block.kind, BlockKind::CodeBlock { lang, .. } if lang == "rust")
        )
    );
}

#[test]
fn mermaid_source_is_included_in_the_search_projection() {
    let doc = parse("```mermaid\nsequenceDiagram\nA->>B: hello\n```\n");
    let index = crate::search::text_index(&doc);
    assert!(index.text.contains("sequenceDiagram"));
    assert!(index.text.contains("A->>B: hello"));
}

fn list_tasks(blocks: &[Block], out: &mut Vec<(Option<bool>, Option<usize>)>) {
    for block in blocks {
        match &block.kind {
            BlockKind::List { items, .. } => {
                for item in items {
                    out.push((item.checked, item.task_offset));
                    list_tasks(&item.blocks, out);
                }
            }
            BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                list_tasks(blocks, out);
            }
            _ => {}
        }
    }
}

#[test]
fn task_list_offsets_point_at_the_marker_middle_byte() {
    let source = "- [ ] todo\n- [x] done\n- [X] upper\n";
    let doc = parse(source);
    let mut tasks = Vec::new();
    list_tasks(&doc.blocks, &mut tasks);
    assert_eq!(tasks.len(), 3);
    for ((checked, offset), expected_checked) in tasks.iter().zip([false, true, true]) {
        assert_eq!(*checked, Some(expected_checked));
        let offset = offset.expect("task offset");
        assert_eq!(source.as_bytes()[offset - 1], b'[');
        assert_eq!(source.as_bytes()[offset + 1], b']');
        if expected_checked {
            assert!(matches!(source.as_bytes()[offset], b'x' | b'X'));
        } else {
            assert_eq!(source.as_bytes()[offset], b' ');
        }
    }
}

#[test]
fn nested_task_lists_record_exact_offsets() {
    let source = "- [ ] parent\n  - [x] child\n    - [ ] grandchild\n";
    let doc = parse(source);
    let mut tasks = Vec::new();
    list_tasks(&doc.blocks, &mut tasks);
    assert_eq!(tasks.len(), 3);
    let offsets: Vec<usize> = tasks.iter().filter_map(|(_, offset)| *offset).collect();
    assert_eq!(offsets.len(), 3);
    for offset in offsets {
        assert_eq!(source.as_bytes()[offset - 1], b'[');
        assert_eq!(source.as_bytes()[offset + 1], b']');
    }
}

#[test]
fn task_offsets_inside_details_fragments_are_dropped() {
    // A single raw HTML block whose inner Markdown is extracted as an
    // owned string and re-parsed (offsets cannot be mapped to the source).
    let source = "<details><summary>s</summary>\n- [ ] hidden\n</details>\n";
    let doc = parse(source);
    let mut tasks = Vec::new();
    list_tasks(&doc.blocks, &mut tasks);
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].0, Some(false));
    assert_eq!(
        tasks[0].1, None,
        "re-parsed HTML fragments must not claim original source offsets"
    );
}

#[test]
fn toggle_task_checkbox_helpers_validate_and_preserve_bytes() {
    let source = "- [ ] todo\n- [x] done\n";
    let doc = parse(source);
    let mut tasks = Vec::new();
    list_tasks(&doc.blocks, &mut tasks);
    let unchecked = tasks[0].1.expect("offset");
    let checked = tasks[1].1.expect("offset");

    let toggled = toggle_task_checkbox(source, unchecked, true).expect("toggle on");
    assert_eq!(toggled, "- [x] todo\n- [x] done\n");
    let toggled = toggle_task_checkbox(&toggled, unchecked, false).expect("toggle off");
    assert_eq!(toggled, "- [ ] todo\n- [x] done\n");
    let toggled = toggle_task_checkbox(source, checked, false).expect("uncheck");
    assert_eq!(toggled, "- [ ] todo\n- [ ] done\n");

    // Wrong offsets / non-marker bytes are rejected without changes.
    assert_eq!(toggle_task_checkbox(source, 0, true), None);
    assert_eq!(toggle_task_checkbox(source, 1, true), None);
    assert_eq!(
        toggle_task_checkbox("hello [a] world", 7, true),
        None,
        "arbitrary bracket text is not a task marker"
    );
    assert_eq!(toggle_task_checkbox(source, usize::MAX, true), None);
    // A literal BOM-prefixed string accepts offsets either inside the
    // string or relative to the decoded-without-BOM text.
    let bom_source = "\u{feff}- [ ] x";
    let direct = toggle_task_checkbox(bom_source, 6, true).expect("absolute offset");
    assert_eq!(direct, "\u{feff}- [x] x");
    let relative = toggle_task_checkbox(bom_source, 3, true).expect("relative offset");
    assert_eq!(relative, "\u{feff}- [x] x");
}

#[test]
fn toggle_task_checkbox_bytes_preserves_bom_crlf_and_multibyte_text() {
    let text = "日本語の説明\r\n- [ ] タスク\r\n";
    let doc = parse(text);
    let mut tasks = Vec::new();
    list_tasks(&doc.blocks, &mut tasks);
    let offset = tasks[0].1.expect("offset");
    let mut raw = vec![0xEF, 0xBB, 0xBF];
    raw.extend_from_slice(text.as_bytes());

    let toggled = toggle_task_checkbox_bytes(&raw, offset, true).expect("toggle");
    assert!(toggled.starts_with(&[0xEF, 0xBB, 0xBF]));
    assert_eq!(toggled.len(), raw.len());
    let expected = text.replacen("[ ]", "[x]", 1);
    assert_eq!(&toggled[3..], expected.as_bytes());
    assert!(toggled.windows(2).any(|pair| pair == b"\r\n"));
    // All other bytes are identical.
    let changed = raw.iter().zip(&toggled).filter(|(a, b)| a != b).count();
    assert_eq!(changed, 1);

    // BOM-preserving uncheck from an `[X]` marker.
    let upper = "- [X] done\n";
    let doc = parse(upper);
    let mut tasks = Vec::new();
    list_tasks(&doc.blocks, &mut tasks);
    let offset = tasks[0].1.expect("offset");
    let mut raw = vec![0xEF, 0xBB, 0xBF];
    raw.extend_from_slice(upper.as_bytes());
    let toggled = toggle_task_checkbox_bytes(&raw, offset, false).expect("uncheck");
    assert_eq!(&toggled[3..], b"- [ ] done\n");

    // Shifted offset (e.g. file externally edited) must not corrupt bytes.
    assert_eq!(
        toggle_task_checkbox_bytes(b"\xEF\xBB\xBF- [ ] x\n", 99, true),
        None
    );
    // Byte range that does not contain `[` / `]` is rejected.
    assert_eq!(
        toggle_task_checkbox_bytes(b"\xEF\xBB\xBF- [ ] x\n", 0, true),
        None
    );
}

#[test]
fn chunked_section_offsets_compose_with_task_offsets() {
    let mut source = String::new();
    for i in 0..900 {
        source.push_str(&format!(
            "paragraph {i} with enough filler text to build multiple sections.\n\n"
        ));
    }
    source.push_str("- [ ] tail task\n");
    let chunked = crate::chunks::ChunkedMarkdown::build(std::sync::Arc::from(source.as_str()));
    assert!(chunked.sections().len() > 1);
    let target_section = chunked.sections().last().expect("last section");
    assert!(target_section.byte_range.start > 0);
    let section_doc = Document::parse(target_section.slice(chunked.source()));
    let mut tasks = Vec::new();
    list_tasks(&section_doc.blocks, &mut tasks);
    assert_eq!(tasks.len(), 1);
    let local = tasks[0].1.expect("local offset");
    let global = target_section.byte_range.start + local;
    let raw = source.as_bytes();
    assert_eq!(raw[global - 1], b'[');
    assert_eq!(raw[global], b' ');
    assert_eq!(raw[global + 1], b']');
    let toggled = toggle_task_checkbox_bytes(raw, global, true).expect("global toggle");
    let toggled_text = String::from_utf8(toggled).expect("utf8");
    assert!(toggled_text.ends_with("- [x] tail task\n"));
    assert_eq!(
        toggled_text.matches("- [x] tail task").count(),
        1,
        "only the target task changed"
    );
}

#[test]
fn inline_ast_stays_compact() {
    let size = std::mem::size_of::<Inline>();
    assert!(size <= 24, "Inline grew to {size} bytes");
}

#[test]
fn block_ast_does_not_grow() {
    let block = std::mem::size_of::<Block>();
    let kind = std::mem::size_of::<BlockKind>();
    assert!(block <= 104, "Block grew to {block} bytes");
    assert!(kind <= 80, "BlockKind grew to {kind} bytes");
}

#[test]
fn source_slice_heading_whole_and_partial() {
    let md = "## Hello\n";
    let doc = parse(md);
    let id = doc.blocks[0].id;
    assert_eq!(doc.block_source_slice(md, id), Some("## Hello"));
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 0, id, 5),
        Some("## Hello")
    );
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 1, id, 4),
        Some("ell")
    );
    assert_eq!(doc.source_slice_for_text_span(md, id, 0, id, 2), Some("He"));
}

#[test]
fn source_slice_paragraph_and_inline_formatting() {
    let md = "Hello **bold** world\n";
    let doc = parse(md);
    let id = doc.blocks[0].id;
    // Whole inline bold -> includes `**`.
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 6, id, 10),
        Some("**bold**")
    );
    // Strictly inside bold -> inner text only.
    assert_eq!(doc.source_slice_for_text_span(md, id, 7, id, 9), Some("ol"));
    // Spanning plain text across bold.
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 2, id, 13),
        Some("llo **bold** wo")
    );
    // Plain prefix only.
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 0, id, 5),
        Some("Hello")
    );
    // Whole paragraph.
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 0, id, 16),
        Some("Hello **bold** world")
    );
    assert!(!doc.inline_source_ranges(id).is_empty());
}

#[test]
fn source_slice_emphasis_strike_code_and_link() {
    let md = "*em* ~~del~~ `code` [link](https://example.com)\n";
    let doc = parse(md);
    let id = doc.blocks[0].id;
    // Plain: "em del code link"
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 0, id, 2),
        Some("*em*")
    );
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 3, id, 6),
        Some("~~del~~")
    );
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 7, id, 11),
        Some("`code`")
    );
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 8, id, 10),
        Some("od")
    );
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 12, id, 16),
        Some("[link](https://example.com)")
    );
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 13, id, 15),
        Some("in")
    );
}

#[test]
fn source_slice_nested_inline_uses_outermost_delimiters() {
    let md = "**[click](https://example.com)**\n";
    let doc = parse(md);
    let id = doc.blocks[0].id;
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 0, id, 5),
        Some("**[click](https://example.com)**")
    );
    assert_eq!(
        doc.source_slice_for_text_span(md, id, 1, id, 4),
        Some("lic")
    );
}

#[test]
fn source_slice_task_list_nested_list_and_quote() {
    let md = "- [ ] task\n- [x] done\n\n> quote\n\n> - [ ] nested\n";
    let doc = parse(md);
    let (first_id, second_id) = match &doc.blocks[0].kind {
        BlockKind::List { items, .. } => (items[0].blocks[0].id, items[1].blocks[0].id),
        other => panic!("expected list, got {other:?}"),
    };
    assert_eq!(
        doc.source_slice_for_text_span(md, first_id, 0, first_id, 4),
        Some("- [ ] task")
    );
    assert_eq!(
        doc.source_slice_for_text_span(md, first_id, 1, first_id, 3),
        Some("as")
    );
    assert_eq!(
        doc.source_slice_for_text_span(md, second_id, 0, second_id, 4),
        Some("- [x] done")
    );

    let quote_p_id = match &doc.blocks[1].kind {
        BlockKind::Quote { blocks, .. } => blocks[0].id,
        other => panic!("expected quote, got {other:?}"),
    };
    assert_eq!(
        doc.source_slice_for_text_span(md, quote_p_id, 0, quote_p_id, 5),
        Some("> quote")
    );

    let nested_p_id = match &doc.blocks[2].kind {
        BlockKind::Quote { blocks, .. } => match &blocks[0].kind {
            BlockKind::List { items, .. } => items[0].blocks[0].id,
            other => panic!("expected nested list, got {other:?}"),
        },
        other => panic!("expected quote, got {other:?}"),
    };
    assert_eq!(
        doc.source_slice_for_text_span(md, nested_p_id, 0, nested_p_id, 6),
        Some("> - [ ] nested")
    );
}

#[test]
fn source_slice_nested_list_and_code_block() {
    let md = "- outer\n  - [ ] inner\n\n```rust\nfn main() {}\n```\n";
    let doc = parse(md);
    let (outer_id, inner_id) = match &doc.blocks[0].kind {
        BlockKind::List { items, .. } => {
            let outer_id = items[0].blocks[0].id;
            let inner_id = match &items[0].blocks[1].kind {
                BlockKind::List { items: sub, .. } => sub[0].blocks[0].id,
                other => panic!("expected sublist, got {other:?}"),
            };
            (outer_id, inner_id)
        }
        other => panic!("expected list, got {other:?}"),
    };
    assert_eq!(
        doc.source_slice_for_text_span(md, inner_id, 0, inner_id, 5),
        Some("- [ ] inner")
    );
    assert_eq!(
        doc.source_slice_for_text_span(md, outer_id, 0, inner_id, 5),
        Some("- outer\n  - [ ] inner")
    );

    let code_id = doc.blocks[1].id;
    assert_eq!(
        doc.source_slice_for_text_span(md, code_id, 0, code_id, 13),
        Some("```rust\nfn main() {}\n```")
    );
    assert_eq!(
        doc.source_slice_for_text_span(md, code_id, 3, code_id, 7),
        Some("main")
    );
    assert_eq!(
        doc.source_slice_for_text_span(md, code_id, 0, code_id, 2),
        Some("fn")
    );
}

#[test]
fn source_slice_multi_block_and_japanese_multibyte() {
    let md = "## 見出し\n\n日本語と**太字**です\n\n- [ ] タスク\n";
    let doc = parse(md);
    let h_id = doc.blocks[0].id;
    let p_id = doc.blocks[1].id;
    let task_id = match &doc.blocks[2].kind {
        BlockKind::List { items, .. } => items[0].blocks[0].id,
        other => panic!("expected list, got {other:?}"),
    };
    // Whole Japanese heading.
    assert_eq!(
        doc.source_slice_for_text_span(md, h_id, 0, h_id, "見出し".len()),
        Some("## 見出し")
    );
    // Partial Japanese bold inside paragraph.
    let bold_start = "日本語と".len();
    let bold_end = bold_start + "太字".len();
    assert_eq!(
        doc.source_slice_for_text_span(md, p_id, bold_start, p_id, bold_end),
        Some("**太字**")
    );
    // Mid-codepoint offsets snap cleanly instead of panicking.
    let mid_slice = doc.source_slice_for_text_span(md, p_id, 1, p_id, 5);
    assert!(mid_slice.is_some());
    // Cross-block selection spanning heading -> paragraph -> task.
    assert_eq!(
        doc.source_slice_for_text_span(md, h_id, 0, task_id, "タスク".len()),
        Some("## 見出し\n\n日本語と**太字**です\n\n- [ ] タスク")
    );
}

#[test]
fn source_slice_details_and_invalid_bounds_are_safe() {
    // Open `<details>` with a blank line parses inner Markdown directly
    // with real source ranges.
    let open_md = "<details>\n<summary>Title</summary>\n\nInner **text**\n\n</details>\n";
    let open_doc = parse(open_md);
    let details = &open_doc.blocks[0];
    let outer = open_doc
        .block_source_slice(open_md, details.id)
        .expect("details range");
    assert!(outer.starts_with("<details>"));
    assert!(outer.ends_with("</details>"));
    if let BlockKind::Details { blocks, .. } = &details.kind {
        let inner = blocks.first().expect("inner paragraph");
        assert_eq!(
            open_doc.block_source_slice(open_md, inner.id),
            Some("Inner **text**")
        );
    }

    // Compact `<details>` re-parses its inner Markdown via `import_markdown`
    // (`base_offset: None`), so inner children safely return `None`.
    let compact_md = "<details><summary>Title</summary>\nInner **text**\n</details>\n";
    let compact_doc = parse(compact_md);
    let compact_details = &compact_doc.blocks[0];
    assert!(
        compact_doc
            .block_source_slice(compact_md, compact_details.id)
            .is_some()
    );
    if let BlockKind::Details { blocks, .. } = &compact_details.kind {
        if let Some(inner) = blocks.first() {
            assert_eq!(compact_doc.block_source_range(inner.id), None);
            assert_eq!(
                compact_doc.source_slice_for_text_span(compact_md, inner.id, 0, inner.id, 5),
                None
            );
        }
    }

    // Invalid ordering / out-of-range ids return None.
    assert_eq!(
        open_doc.source_slice_for_text_span(open_md, 999, 0, 999, 1),
        None
    );
    assert_eq!(
        open_doc.source_slice_for_text_span(open_md, 0, 5, 0, 1),
        None
    );
    assert_eq!(
        open_doc.source_slice_for_text_span_with_offset(open_md, usize::MAX, 0, 0, 0, 1),
        None
    );
}

#[test]
fn source_slice_with_chunked_markdown_offset() {
    let mut source = String::new();
    for i in 0..1200 {
        source.push_str(&format!(
            "paragraph {i} with some words to pad sections\n\n"
        ));
    }
    source.push_str("## Final **Section**\n");
    let chunked = crate::chunks::ChunkedMarkdown::build(std::sync::Arc::from(source.as_str()));
    assert!(chunked.sections().len() > 1);
    let section = chunked.sections().last().expect("last section");
    let base = section.byte_range.start;
    let doc = parse(section.slice(chunked.source()));
    let heading_id = doc.blocks.last().expect("heading").id;
    assert_eq!(
        doc.source_slice_for_text_span_with_offset(
            chunked.source(),
            base,
            heading_id,
            0,
            heading_id,
            "Final Section".len(),
        ),
        Some("## Final **Section**")
    );
    assert_eq!(
        doc.source_slice_for_text_span_with_offset(
            chunked.source(),
            base,
            heading_id,
            "Final ".len(),
            heading_id,
            "Final Section".len(),
        ),
        Some("**Section**")
    );
}
