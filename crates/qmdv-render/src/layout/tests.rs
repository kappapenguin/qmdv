use super::blocks::*;
use super::inline::*;
use super::table::*;
use super::types::*;
use super::*;
use crate::canvas::Canvas;
use crate::media::{ImageSource, MediaContext};
use qmdv_core::doc::{AlertKind, BlockKind, Inline};
use qmdv_highlight::Highlighter;
use std::path::PathBuf;
use std::sync::Arc;

fn fonts() -> Option<Fonts> {
    let mut fonts = Fonts::new();
    fonts.load_system_fonts();
    (!fonts.db().is_empty()).then_some(fonts)
}

#[test]
fn long_list_height_is_stable_while_scrolling() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let mut md = String::new();
    for i in 0..300 {
        md.push_str(&format!("- item {i}\n"));
    }
    md.push_str("\nAfter the list.\n");
    let doc = Document::parse(&md);

    let mut cache = HeightCache::new();
    let first = layout_with_heights(
        &mut fonts,
        &doc,
        &mut cache,
        &mut CodeBlockStyles::default(),
        0.0..200.0,
        320.0,
        &theme,
        None,
    );
    let total_at_top = cache.total_height(&doc, 320.0, &theme, None);
    assert!(first.total > 0.0);

    // Scroll deep into the list: earlier code truncated the tail and the
    // cached height shrank, making `max_scroll` collapse.
    let deep_y = first.total * 0.9;
    let scrolled = layout_with_heights(
        &mut fonts,
        &doc,
        &mut cache,
        &mut CodeBlockStyles::default(),
        deep_y..(deep_y + 200.0),
        320.0,
        &theme,
        None,
    );
    assert!(!scrolled.lines.is_empty(), "expected visible list items");
    let total_scrolled = cache.total_height(&doc, 320.0, &theme, None);
    let delta = (total_scrolled - total_at_top).abs();
    assert!(
        delta <= total_at_top * 0.05,
        "total height drifted while scrolling: {total_at_top} -> {total_scrolled}"
    );

    // Scrolling back to the top must not shrink it either.
    let _ = layout_with_heights(
        &mut fonts,
        &doc,
        &mut cache,
        &mut CodeBlockStyles::default(),
        0.0..200.0,
        320.0,
        &theme,
        None,
    );
    let total_back = cache.total_height(&doc, 320.0, &theme, None);
    assert!((total_back - total_scrolled).abs() <= total_at_top * 0.05);
}

#[test]
fn width_change_invalidates_heights() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse(&"wrap me ".repeat(200));
    let mut cache = HeightCache::new();
    layout_with_heights(
        &mut fonts,
        &doc,
        &mut cache,
        &mut CodeBlockStyles::default(),
        0.0..200.0,
        320.0,
        &theme,
        None,
    );
    let narrow = cache.total_height(&doc, 320.0, &theme, None);
    // Force measurement at a different width; estimates must be rebuilt.
    let key_before = cache.key.clone();
    let _ = layout_with_heights(
        &mut fonts,
        &doc,
        &mut cache,
        &mut CodeBlockStyles::default(),
        0.0..200.0,
        900.0,
        &theme,
        None,
    );
    assert_ne!(cache.key, key_before);
    let wide = cache.total_height(&doc, 900.0, &theme, None);
    assert!(
        wide < narrow,
        "wider viewport should be shorter: {wide} vs {narrow}"
    );
}

#[test]
fn code_block_virtualization_keeps_total_height() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let mut md = String::from("```\n");
    for i in 0..5000 {
        md.push_str(&format!("line {i}\n"));
    }
    md.push_str("```\n");
    let doc = Document::parse(&md);
    let line_height = theme.line_height_for(theme.base_font_size);
    let mut cache = HeightCache::new();
    let top = layout_with_heights(
        &mut fonts,
        &doc,
        &mut cache,
        &mut CodeBlockStyles::default(),
        0.0..300.0,
        400.0,
        &theme,
        None,
    );
    let expected = line_height * 5001.0 + theme.block_gap;
    assert!((top.total - expected).abs() < 1.0, "total {}", top.total);
    // The off-screen estimate matches the laid-out total (header included).
    let estimated = content_height(&doc, 400.0, &theme);
    assert!(
        (estimated - top.total).abs() < 1.0,
        "estimate {estimated} != laid-out {}",
        top.total
    );
    // Only a handful of rows should be shaped even for 5000 lines.
    assert!(top.lines.len() < 40, "shaped {} lines", top.lines.len());

    let mid = layout_with_heights(
        &mut fonts,
        &doc,
        &mut cache,
        &mut CodeBlockStyles::default(),
        expected / 2.0..(expected / 2.0 + 300.0),
        400.0,
        &theme,
        None,
    );
    assert!(!mid.lines.is_empty());
}

#[test]
fn code_block_header_shows_filename_language_and_copy_target() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("```rust:src/main.rs\nfn main() {}\n```\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
    let header = lines
        .iter()
        .find(|line| line.code_copy.is_some())
        .expect("code block header");
    assert_eq!(header.background, Some(theme.table_header_bg));
    assert!(
        (header.height - theme.line_height_for(theme.base_font_size)).abs() < 0.01,
        "header height should be one line"
    );
    let text: String = header
        .fragments
        .iter()
        .map(|fragment| fragment.text.as_str())
        .collect();
    assert!(text.contains("src/main.rs"), "missing filename: {text:?}");
    assert!(text.contains("rust"), "missing language: {text:?}");
    assert!(
        !text.contains("コピー"),
        "the copy button must be icon-only: {text:?}"
    );

    let copy = header.code_copy.expect("copy target");
    assert!(
        (copy.rect.width - header.height).abs() < 0.01,
        "the copy button should be a square icon target"
    );
    assert!(copy.rect.y >= header.y);
    assert!(copy.rect.y + copy.rect.height <= header.y + header.height + 0.01);
    assert!(copy.rect.x >= header.x);
    assert!(copy.rect.x + copy.rect.width <= header.x + 600.0);

    // The target is hit-testable through the renderer snapshot.
    let mut renderer = crate::Renderer::new();
    let mut canvas = Canvas::new(600, 200);
    renderer.render(
        &mut fonts,
        crate::Frame {
            doc: &doc,
            scroll_y: 0.0,
            width: 600.0,
            height: 200.0,
            canvas: &mut canvas.as_mut(),
            theme: &theme,
        },
    );
    let x = copy.rect.x + copy.rect.width * 0.5;
    let y = copy.rect.y + copy.rect.height * 0.5;
    assert_eq!(renderer.code_copy_at(x, y), Some(copy.block));
    assert_eq!(renderer.code_copy_at(x, y + 200.0), None);
}

#[test]
fn nested_quotes_accumulate_bars() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("> > deep\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 400.0, &theme);
    let quote_line = lines
        .iter()
        .find(|l| !l.fragments.is_empty())
        .expect("quote text line");
    assert_eq!(quote_line.left_bars.len(), 2);
}

#[test]
fn quote_text_uses_the_muted_quote_color() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("> plain quote text\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 400.0, &theme);
    let glyphs = lines
        .iter()
        .flat_map(|line| &line.fragments)
        .flat_map(|fragment| &fragment.glyphs)
        .collect::<Vec<_>>();
    assert!(!glyphs.is_empty());
    assert!(glyphs.iter().all(|g| g.color == theme.quote_text));
    assert_ne!(theme.quote_text, theme.text);
}

#[test]
fn lines_carry_their_top_level_block_id() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("# head\n\nbody\n\n- item\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..500.0, 400.0, &theme);
    assert!(!lines.is_empty());
    assert!(lines.iter().all(|line| line.block < doc.blocks.len()));
    // Nested list content shares the list's top-level id.
    let list_block = doc
        .blocks
        .iter()
        .position(|b| matches!(b.kind, qmdv_core::doc::BlockKind::List { .. }))
        .expect("list block");
    let list_line = lines
        .iter()
        .find(|line| {
            line.fragments
                .iter()
                .any(|fragment| fragment.text.contains("item"))
        })
        .expect("list line");
    assert_eq!(list_line.block, list_block);
}

#[test]
fn estimates_are_consistent_with_layout() {
    let theme = Theme::light();
    let doc = Document::parse("# h\n\ntext\n\n- a\n- b\n\n> q\n\n```\nx\n```\n");
    let estimated = content_height(&doc, 400.0, &theme);
    assert!(estimated > 0.0);
    assert_eq!(
        estimate_all(
            &doc,
            content_width(400.0, &theme),
            &theme,
            None,
            true,
            None,
            false
        )
        .len(),
        8
    );
}

#[test]
fn code_block_rows_are_line_local_and_copy_correctly() {
    use crate::selection::{Selection, TextPos, text_for};

    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("```\nlet a = 1;\nlet b = 2;\nlet c = 3;\n```\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
    let expected = ["let a = 1;", "let b = 2;", "let c = 3;"];
    let code_lines: Vec<(usize, &Line)> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.fragments.iter().any(|f| f.style.code))
        .collect();
    assert_eq!(code_lines.len(), expected.len(), "unexpected row count");
    for (index, (line_index, line)) in code_lines.iter().enumerate() {
        let fragment = &line.fragments[0];
        assert_eq!(fragment.text, expected[index], "row {index} text");
        assert_eq!(fragment.byte_range, 0..expected[index].len());
        assert!(
            fragment
                .glyphs
                .iter()
                .all(|g| g.byte <= g.byte_end && g.byte_end <= fragment.text.len()),
            "row {index} glyph bytes out of range"
        );
        let selection = Selection::new(
            TextPos {
                line: *line_index,
                frag: 0,
                byte: 0,
            },
            TextPos {
                line: *line_index,
                frag: 0,
                byte: fragment.text.len(),
            },
        );
        assert_eq!(text_for(&lines, &selection), expected[index]);
    }
}

#[test]
fn markdown_code_block_uses_token_colors_when_loaded() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    // Force the lazy syntect resources to load (the app does this on a
    // background thread after the first frame).
    let _ = Highlighter::global();
    let theme = Theme::light();
    let doc = Document::parse("```rust\nfn main() { let s = \"hello\"; }\n```\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
    let colors: std::collections::HashSet<_> = lines
        .iter()
        .filter(|line| line.background.is_some())
        .flat_map(|line| &line.fragments)
        .flat_map(|fragment| &fragment.glyphs)
        .map(|glyph| (glyph.color.r, glyph.color.g, glyph.color.b))
        .collect();
    assert!(
        colors.len() > 1,
        "expected highlighted code-block tokens, got {colors:?}"
    );
}

#[test]
fn markdown_code_block_with_unknown_language_gets_generic_colors() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let _ = Highlighter::global();
    let theme = Theme::light();
    let doc = Document::parse("```unknown-lang\nlet s = \"hello\"; // note\n```\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
    let colors: std::collections::HashSet<_> = lines
        .iter()
        .filter(|line| line.background.is_some())
        .flat_map(|line| &line.fragments)
        .flat_map(|fragment| &fragment.glyphs)
        .map(|glyph| (glyph.color.r, glyph.color.g, glyph.color.b))
        .collect();
    // GitHub generic palette: keyword / string / comment.
    assert!(
        colors.contains(&(0xd7, 0x3a, 0x49)),
        "keyword colour missing: {colors:?}"
    );
    assert!(
        colors.contains(&(0x03, 0x2f, 0x62)),
        "string colour missing: {colors:?}"
    );
    assert!(
        colors.contains(&(0x6a, 0x73, 0x7d)),
        "comment colour missing: {colors:?}"
    );
}

#[test]
fn code_blocks_in_the_same_container_keep_distinct_highlight_sources() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    // Force the lazy syntect resources to load.
    let _ = Highlighter::global();
    let theme = Theme::light();
    let doc =
        Document::parse("> ```rust\n> fn aaa() {}\n> ```\n>\n> ```rust\n> fn bbb() {}\n> ```\n");
    let mut renderer = crate::Renderer::new();
    let mut canvas = Canvas::new(600, 400);
    // Two frames so the second one is served entirely from the cache.
    for frame in 0..2 {
        renderer.render(
            &mut fonts,
            crate::Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 400.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let text: String = renderer
            .snapshot()
            .expect("snapshot")
            .lines
            .iter()
            .map(|line| {
                line.fragments
                    .iter()
                    .map(|fragment| fragment.text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("fn aaa() {}"),
            "frame {frame}: first code block missing: {text:?}"
        );
        assert!(
            text.contains("fn bbb() {}"),
            "frame {frame}: second code block reused the first one's cached text: {text:?}"
        );
    }
}

#[test]
fn code_block_trailing_newline_adds_no_background_row() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("```\nalpha\nbeta\ngamma\n```\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
    let code_rows = lines
        .iter()
        .filter(|line| line.source_row.is_some())
        .count();
    assert_eq!(code_rows, 3, "trailing newline produced an extra row");
}

#[test]
fn table_and_hard_break_rows_keep_line_local_offsets() {
    use crate::selection::{Selection, TextPos, text_for};

    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("| a | b |\n| - | - |\n| 1 | 2 |\n\nfirst line  \nsecond line\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);

    // Table cells are shaped as individual line-local fragments.
    let cell_line = lines
        .iter()
        .position(|line| {
            line.fragments.len() == 1
                && line.fragments[0].text == "a"
                && line.fragments[0].style.bold
        })
        .expect("table header cell");
    let header = &lines[cell_line].fragments[0];
    assert_eq!(header.byte_range, 0..header.text.len());
    assert!(
        header
            .glyphs
            .iter()
            .all(|g| g.byte_end <= header.text.len())
    );
    let body_line = lines
        .iter()
        .position(|line| line.fragments.len() == 1 && line.fragments[0].text == "2")
        .expect("table body cell");
    let body = &lines[body_line].fragments[0];
    assert_eq!(body.byte_range, 0..body.text.len());
    let query = qmdv_core::search::SearchQuery::new("2");
    let hits = qmdv_core::search::find_matches_in(&body.text, &query);
    assert_eq!(hits.len(), 1);
    assert_eq!(&body.text[hits[0].clone()], "2");
    assert!(body.glyphs.iter().any(|g| g.byte == hits[0].start));
    // Selection copying works per cell.
    let selection = Selection::new(
        TextPos {
            line: body_line,
            frag: 0,
            byte: 0,
        },
        TextPos {
            line: body_line,
            frag: 0,
            byte: body.text.len(),
        },
    );
    assert_eq!(text_for(&lines, &selection), "2");

    let first = lines
        .iter()
        .position(|line| line.fragments.iter().any(|f| f.text == "first line"))
        .expect("hard-break first line");
    let second = lines
        .iter()
        .position(|line| line.fragments.iter().any(|f| f.text == "second line"))
        .expect("hard-break second line");
    assert!(second > first);
    let last = &lines[second].fragments[0];
    assert_eq!(last.byte_range, 0..last.text.len());
    let query = qmdv_core::search::SearchQuery::new("second");
    let hits = qmdv_core::search::find_matches_in(&last.text, &query);
    assert_eq!(hits, vec![0..6]);
    assert!(last.glyphs.iter().any(|g| g.byte == 0));
    let selection = Selection::new(
        TextPos {
            line: first,
            frag: 0,
            byte: 0,
        },
        TextPos {
            line: second,
            frag: 0,
            byte: last.text.len(),
        },
    );
    assert_eq!(text_for(&lines, &selection), "first line\nsecond line");
}

#[test]
fn wrapped_paragraph_fragments_are_line_local() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse(&"word ".repeat(120));
    let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 240.0, &theme);
    assert!(lines.len() > 2, "expected several wrapped lines");
    for line in &lines {
        for fragment in &line.fragments {
            assert!(
                !fragment.text.contains('\n'),
                "fragment spans multiple lines: {:?}",
                fragment.text
            );
            assert_eq!(fragment.byte_range, 0..fragment.text.len());
            assert!(
                fragment
                    .glyphs
                    .iter()
                    .all(|g| g.byte_end <= fragment.text.len())
            );
        }
    }
}

#[test]
fn inline_math_keeps_the_paragraph_in_one_logical_group() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("before $x$ after\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 500.0, &theme);
    let paragraph: Vec<&Line> = lines
        .iter()
        .filter(|line| !line.fragments.is_empty() || !line.maths.is_empty())
        .collect();
    assert!(!paragraph.is_empty(), "paragraph laid out no lines");
    let logical = paragraph[0].logical;
    assert_ne!(logical, 0, "paragraph must carry a logical group");
    assert!(
        paragraph.iter().all(|line| line.logical == logical),
        "inline math split the paragraph: {:?}",
        paragraph
            .iter()
            .map(|line| line.logical)
            .collect::<Vec<_>>()
    );
}

#[test]
fn hard_break_ends_the_logical_group_before_inline_math() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("line1  \n$x$ line2\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 300.0, &theme);
    let logical_of = |needle: &str| {
        lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.text.contains(needle)))
            .map(|line| line.logical)
            .unwrap_or_else(|| panic!("no line contains {needle:?}"))
    };
    let line1 = logical_of("line1");
    let line2 = logical_of("line2");
    assert_ne!(
        line1, line2,
        "content after a hard break must start a new logical group"
    );
}

#[test]
fn inline_math_after_a_hard_break_keeps_that_lines_group() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("line1  \nline2 $x$ after\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 110.0, &theme);
    let logical_of = |needle: &str| {
        lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.text.contains(needle)))
            .map(|line| line.logical)
            .unwrap_or_else(|| panic!("no line contains {needle:?}"))
    };
    let line1 = logical_of("line1");
    let line2 = logical_of("line2");
    let after = logical_of("after");
    assert_ne!(line1, line2, "hard break must split the group");
    assert_eq!(
        line2, after,
        "inline math must not split the second source line's group"
    );
}

#[test]
fn hard_break_after_inline_math_is_not_swallowed() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("before $x$  \nbar\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 400.0, &theme);
    let logical_of = |needle: &str| {
        lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.text.contains(needle)))
            .map(|line| line.logical)
            .unwrap_or_else(|| panic!("no line contains {needle:?}"))
    };
    assert_ne!(
        logical_of("before"),
        logical_of("bar"),
        "the hard break after $x$ must start a new logical group"
    );
}

#[test]
fn trailing_hard_break_after_inline_math_keeps_two_math_groups() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("before $x$ foo  \n$y$\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 120.0, &theme);
    let maths: Vec<&Line> = lines.iter().filter(|line| !line.maths.is_empty()).collect();
    assert_eq!(maths.len(), 2, "both formulas must be laid out");
    assert_ne!(
        maths[0].logical, maths[1].logical,
        "the hard break must separate the two formula groups"
    );
}

#[test]
fn image_breaks_the_logical_group() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("before ![alt](missing.png) after\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 300.0, &theme);
    let logical_of = |needle: &str| {
        lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.text.contains(needle)))
            .map(|line| line.logical)
            .unwrap_or_else(|| panic!("no line contains {needle:?}"))
    };
    assert_ne!(
        logical_of("before"),
        logical_of("after"),
        "an image is its own logical unit, so the text must not be joined"
    );
}

#[test]
fn inline_math_hard_break_does_not_add_a_blank_line() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let line_height = theme.line_height_for(theme.base_font_size);
    let doc = Document::parse("before $x$  \nbar\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 400.0, &theme);
    let find = |needle: &str| {
        lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.text.contains(needle)))
            .unwrap_or_else(|| panic!("no line contains {needle:?}"))
    };
    let math_line = lines
        .iter()
        .find(|line| !line.maths.is_empty())
        .expect("math line");
    let bar = find("bar");
    let gap = bar.y - math_line.y;
    assert!(
        gap < line_height * 1.5,
        "a single hard break must not add a blank line (gap {gap} vs {line_height})"
    );
}

#[test]
fn multiple_inline_maths_keep_one_logical_group_when_wrapped() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("before $x$ middle $y$ after\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 90.0, &theme);
    let paragraph: Vec<&Line> = lines
        .iter()
        .filter(|line| !line.fragments.is_empty() || !line.maths.is_empty())
        .collect();
    assert!(paragraph.len() > 1, "expected the paragraph to wrap");
    let logical = paragraph[0].logical;
    assert_ne!(logical, 0);
    assert!(
        paragraph.iter().all(|line| line.logical == logical),
        "a second inline formula split the paragraph: {:?}",
        paragraph
            .iter()
            .map(|line| line.logical)
            .collect::<Vec<_>>()
    );
}

#[test]
fn nesting_indent_follows_the_physical_font_size() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let doc = Document::parse("- item\n  - nested\n");
    let mut normal = Theme::light();
    let mut doubled = Theme::light();
    // Isolate the nesting indent from the (separately tested) page margin.
    normal.margin = 0.0;
    doubled.margin = 0.0;
    doubled.base_font_size *= 2.0;

    assert!((indent_step(&normal) - INDENT_STEP).abs() < 0.01);
    assert!((indent_step(&doubled) - INDENT_STEP * 2.0).abs() < 0.01);

    let base_x = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &normal)
        .iter()
        .find(|line| line.marker.is_some())
        .map(|line| line.x)
        .expect("list item");
    let dpi_x = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &doubled)
        .iter()
        .find(|line| line.marker.is_some())
        .map(|line| line.x)
        .expect("list item at 2x");
    assert!(base_x > 0.0, "list items are indented: {base_x}");
    assert!(
        (dpi_x / base_x - 2.0).abs() < 0.01,
        "indent must double with the DPI: {base_x} -> {dpi_x}"
    );
    // The nested item adds one more (scaled) step, so markers stay clear of
    // the body text at 2x.
    let nested_dpi = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &doubled)
        .iter()
        .filter(|line| line.marker.is_some())
        .map(|line| line.x)
        .next_back()
        .expect("nested item");
    assert!(nested_dpi >= dpi_x + INDENT_STEP * 2.0 - 0.01);
}

// --- Phase 3b: tables, task lists, alerts, links, footnotes, code bg ---

#[test]
fn scroll_table_columns_use_natural_width_when_viewport_fits() {
    let theme = Theme::light();
    let widths = scroll_table_column_widths(&[150.0, 750.0], &[100.0, 100.0], 900.0, &theme);
    assert_eq!(widths, vec![150.0, 750.0]);
    // The second column keeps its full 750px instead of wrapping at the
    // old 420px prose cap even though the viewport has room.
    assert!(
        widths[1] > 420.0,
        "2-column table must not wrap at the 420px cap: {widths:?}"
    );
}

#[test]
fn scroll_table_columns_fill_viewport_when_possible_and_scroll_when_wide() {
    let theme = Theme::light();
    // A 2-column table whose natural width exceeds the viewport: the
    // narrow column keeps its natural width and the prose column receives
    // all remaining viewport space instead of wrapping at 420px.
    let widths = scroll_table_column_widths(&[150.0, 1200.0], &[100.0, 100.0], 900.0, &theme);
    assert!(
        (widths[0] - 150.0).abs() < 0.01,
        "narrow column: {widths:?}"
    );
    assert!(
        (widths[1] - 750.0).abs() < 0.01,
        "prose column should fill the remaining viewport: {widths:?}"
    );
    assert!((widths.iter().sum::<f32>() - 900.0).abs() < 0.01);
    // Every column stays at or above its comfortable minimum.
    let widths = scroll_table_column_widths(&[120.0, 3000.0], &[80.0, 120.0], 900.0, &theme);
    assert!(widths[0] >= 80.0, "minimum width respected: {widths:?}");
    assert!(widths[1] >= 120.0);
    // Genuinely wide multi-column tables keep the 420px cap per prose
    // column and exceed the viewport so they scroll horizontally.
    let wide = scroll_table_column_widths(
        &[600.0, 600.0, 600.0, 600.0],
        &[80.0, 80.0, 80.0, 80.0],
        900.0,
        &theme,
    );
    assert!(wide.iter().all(|width| (width - 420.0).abs() < 0.01));
    assert!(wide.iter().sum::<f32>() > 900.0);
}

#[test]
fn table_column_widths_fit_shrink_and_respect_the_minimum() {
    // Fits: natural widths are kept.
    assert_eq!(
        table_column_widths(&[80.0, 120.0], 400.0, 30.0),
        vec![80.0, 120.0]
    );
    // Shrinks proportionally and fills the available width.
    let widths = table_column_widths(&[300.0, 300.0], 400.0, 20.0);
    assert!((widths.iter().sum::<f32>() - 400.0).abs() < 0.5);
    assert!((widths[0] - widths[1]).abs() < 0.5);
    // Narrow columns are clamped to the minimum; the wide one absorbs it.
    let widths = table_column_widths(&[1000.0, 10.0], 400.0, 40.0);
    assert!(widths[1] >= 40.0);
    assert!(widths[0] > widths[1]);
    assert!(widths.iter().sum::<f32>() <= 400.5);
    // Min widths that do not fit are scaled down instead of overflowing.
    let widths = table_column_widths(&[100.0, 100.0, 100.0], 120.0, 60.0);
    assert!((widths.iter().sum::<f32>() - 120.0).abs() < 0.5);
    assert!(table_column_widths(&[], 100.0, 10.0).is_empty());
}

#[test]
fn per_column_minimums_keep_short_cells_from_wrapping() {
    let widths = table_column_widths_min(&[600.0, 10.0], &[80.0, 50.0], 300.0);
    assert!(widths[1] >= 49.99, "minimum not respected: {widths:?}");
    assert!(widths[0] >= 79.99);
    assert!((widths.iter().sum::<f32>() - 300.0).abs() < 0.5);
}

fn glyph_bounds(line: &Line) -> (f32, f32) {
    let mut left = f32::INFINITY;
    let mut right = f32::NEG_INFINITY;
    for fragment in &line.fragments {
        for glyph in &fragment.glyphs {
            left = left.min(glyph.x as f32);
            right = right.max(glyph.x as f32 + glyph.w.max(1.0));
        }
    }
    (left, right)
}

/// Table column boundaries, recovered from the 1px vertical grid fills.
fn table_boundaries(lines: &[Line]) -> Vec<f32> {
    let mut boundaries: Vec<f32> = lines
        .iter()
        .flat_map(|line| &line.decorations)
        .filter(|decoration| decoration.w <= 1.5 && decoration.h > 3.0)
        .map(|decoration| decoration.x)
        .collect();
    boundaries.sort_by(|a, b| a.partial_cmp(b).unwrap());
    boundaries.dedup_by(|a, b| (*a - *b).abs() < 0.5);
    boundaries
}

#[test]
fn table_cells_are_aligned_per_column() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("| L | C | R |\n| :-- | :-: | --: |\n| aaa | bbb | ccc |\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
    let find = |text: &str| {
        lines
            .iter()
            .position(|line| line.fragments.iter().any(|f| f.text == text))
            .unwrap_or_else(|| panic!("cell {text:?}"))
    };
    let a = &lines[find("aaa")];
    let b = &lines[find("bbb")];
    let c = &lines[find("ccc")];
    let (a_left, _) = glyph_bounds(a);
    let (b_left, b_right) = glyph_bounds(b);
    let (c_left, c_right) = glyph_bounds(c);
    assert!(a_left < b_left && b_left < c_left, "column order");

    let boundaries = table_boundaries(&lines);
    assert!(
        boundaries.len() >= 4,
        "expected a 3-column grid: {boundaries:?}"
    );
    let table_left = boundaries[0];
    let table_right = *boundaries.last().unwrap();
    let pad = theme.table_pad_x();
    // Left-aligned first column hugs the left padding.
    assert!((a_left - (table_left + pad)).abs() <= 1.5);
    // Right-aligned last column hugs the right padding.
    assert!((c_right - (table_right - pad)).abs() <= 1.5);
    // Centered middle column is centered between its two boundaries.
    let middle = (b_left + b_right) * 0.5;
    let column_center = (boundaries[1] + boundaries[2]) * 0.5;
    assert!((middle - column_center).abs() <= 1.5);
    assert!(!a.fragments[0].style.bold);
}

#[test]
fn narrow_table_cells_wrap_and_raise_the_row_height() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let text = "one two three four five six seven eight nine ten";
    let doc = Document::parse(&format!(
        "| header | other |\n| - | - |\n| {text} | short |\n"
    ));
    let lines = layout_lines(&mut fonts, &doc, 0.0..1200.0, 220.0, &theme);
    // The long cell is split into several visual lines in its column.
    let cell_rows = lines
        .iter()
        .filter(|line| {
            line.fragments
                .iter()
                .all(|f| f.text.split_whitespace().all(|w| text.contains(w)))
                && line.fragments.iter().any(|f| !f.text.is_empty())
        })
        .count();
    assert!(cell_rows > 3, "expected the long cell to wrap: {cell_rows}");
    let header_line = lines
        .iter()
        .find(|line| line.fragments.iter().any(|f| f.text == "header"))
        .expect("header");
    assert!(header_line.fragments[0].style.bold);
}

#[test]
fn task_list_checkboxes_are_drawn_as_markers_only() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("- [x] done\n- [ ] todo\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 400.0, &theme);
    let checked = lines
        .iter()
        .find(|line| {
            line.marker
                .as_ref()
                .is_some_and(|m| m.text.starts_with('\u{2611}'))
        })
        .expect("checked checkbox");
    let unchecked = lines
        .iter()
        .find(|line| {
            line.marker
                .as_ref()
                .is_some_and(|m| m.text.starts_with('\u{2610}'))
        })
        .expect("unchecked checkbox");
    let checked_marker = checked.marker.as_ref().unwrap();
    assert!(
        checked_marker
            .glyphs
            .iter()
            .all(|glyph| glyph.color == theme.task_checked)
    );
    let unchecked_marker = unchecked.marker.as_ref().unwrap();
    assert!(
        unchecked_marker
            .glyphs
            .iter()
            .all(|glyph| glyph.color == theme.task_unchecked)
    );
    // The marker text is not part of the selectable fragments.
    for line in &lines {
        for fragment in &line.fragments {
            assert!(!fragment.text.contains("[x]"));
            assert!(!fragment.text.contains("[ ]"));
        }
    }
    let text = lines
        .iter()
        .flat_map(|line| &line.fragments)
        .map(|fragment| fragment.text.as_str())
        .collect::<String>();
    assert!(text.contains("done"));
    assert!(text.contains("todo"));
}

#[test]
fn alerts_render_a_colored_title_and_background() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let md = "> [!NOTE]\n> note body\n\n> [!TIP]\n> tip body\n\n> [!IMPORTANT]\n> important body\n\n\
              > [!WARNING]\n> warning body\n\n> [!CAUTION]\n> caution body\n";
    let doc = Document::parse(md);
    let lines = layout_lines(&mut fonts, &doc, 0.0..2000.0, 600.0, &theme);
    for (label, kind, body) in [
        ("NOTE", AlertKind::Note, "note body"),
        ("TIP", AlertKind::Tip, "tip body"),
        ("IMPORTANT", AlertKind::Important, "important body"),
        ("WARNING", AlertKind::Warning, "warning body"),
        ("CAUTION", AlertKind::Caution, "caution body"),
    ] {
        let title = lines
            .iter()
            .find(|line| {
                line.fragments
                    .iter()
                    .any(|fragment| fragment.text.contains(label))
            })
            .unwrap_or_else(|| panic!("missing {label} title"));
        let title_glyphs: Vec<_> = title
            .fragments
            .iter()
            .flat_map(|fragment| &fragment.glyphs)
            .collect();
        assert!(
            title_glyphs
                .iter()
                .any(|glyph| glyph.color == theme.alert_color(kind))
        );
        let body_line = lines
            .iter()
            .find(|line| {
                line.fragments
                    .iter()
                    .any(|fragment| fragment.text.contains(body))
            })
            .unwrap_or_else(|| panic!("missing {label} body"));
        assert!(
            body_line
                .decorations
                .iter()
                .any(|decoration| decoration.color == theme.alert_bg(kind))
        );
        assert!(
            body_line
                .left_bars
                .iter()
                .any(|bar| bar.color == theme.alert_color(kind))
        );
    }
}

#[test]
fn inline_code_gets_a_rounded_background() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("before `code` after\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 500.0, &theme);
    let line = lines
        .iter()
        .find(|line| line.fragments.iter().any(|f| f.style.code))
        .expect("code fragment");
    let code = line
        .fragments
        .iter()
        .find(|f| f.style.code)
        .expect("code fragment");
    assert_eq!(code.text, "code");
    let background = line
        .decorations
        .iter()
        .find(|decoration| decoration.color == theme.inline_code_bg)
        .expect("inline code background");
    assert!(background.radius > 0.0);
    let (left, right) = glyph_bounds(line);
    // The box spans the code run, with a little horizontal padding.
    let code_left = code.glyphs.first().unwrap().x as f32;
    let code_right = code
        .glyphs
        .last()
        .map(|g| g.x as f32 + g.w)
        .unwrap_or(code_left);
    assert!(background.x <= code_left);
    assert!(background.x + background.w >= code_right);
    assert!(left <= code_left && right >= code_right);
}

#[test]
fn link_fragments_carry_their_destination() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("see [the docs](https://example.com/a) now\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 600.0, &theme);
    let line = lines
        .iter()
        .find(|line| line.fragments.iter().any(|f| f.link.is_some()))
        .expect("link line");
    let fragment = line
        .fragments
        .iter()
        .find(|f| f.link.is_some())
        .expect("link fragment");
    assert_eq!(fragment.link.as_deref(), Some("https://example.com/a"));
    let glyph = fragment.glyphs.first().expect("glyph");
    let hit = crate::selection::link_at(&lines, glyph.x as f32 + 1.0, line.y + line.height * 0.5);
    assert_eq!(hit, Some("https://example.com/a"));
    // A point on plain text is not a link.
    let plain = lines
        .iter()
        .find(|line| line.fragments.iter().any(|f| f.text.contains("see")))
        .expect("plain text line");
    assert!(crate::selection::link_at(&lines, 1.0, plain.y + 1.0).is_none());
}

#[test]
fn footnote_references_are_superscript_and_definitions_are_appended() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("body[^a]\n\n[^a]: the note text\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..1200.0, 600.0, &theme);
    let reference = lines
        .iter()
        .flat_map(|line| &line.fragments)
        .find(|fragment| fragment.text.contains('\u{00b9}'))
        .expect("superscript reference");
    assert_eq!(reference.link.as_deref(), Some("#fn-1"));
    let glyph = reference.glyphs.first().expect("reference glyph");
    assert_eq!(glyph.color, theme.link);
    let heading = lines
        .iter()
        .flat_map(|line| &line.fragments)
        .any(|fragment| fragment.text == "脚注");
    assert!(heading, "missing footnote section heading");
    let definition = lines
        .iter()
        .flat_map(|line| &line.fragments)
        .any(|fragment| fragment.text.contains("the note text"));
    assert!(definition, "missing footnote definition body");
    let marker = lines
        .iter()
        .filter_map(|line| line.marker.as_ref())
        .any(|marker| marker.text == "1.");
    assert!(marker, "missing definition number");
}

// --- Phase 3b-2: details, kbd/sup/sub and images -------------------

#[test]
fn closed_details_hides_its_body_until_opened() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let md = "<details>\n<summary>More</summary>\n\nhidden body text\n\n</details>\n";
    let mut doc = Document::parse(md);
    let mut cache = HeightCache::new();
    let closed = layout_with_heights(
        &mut fonts,
        &doc,
        &mut cache,
        &mut CodeBlockStyles::default(),
        0.0..2000.0,
        600.0,
        &theme,
        None,
    );
    assert!(
        closed
            .lines
            .iter()
            .flat_map(|line| &line.fragments)
            .any(|fragment| fragment.text.contains("More")),
        "missing summary"
    );
    assert!(
        !closed
            .lines
            .iter()
            .flat_map(|line| &line.fragments)
            .any(|fragment| fragment.text.contains("hidden body")),
        "closed details laid out its body"
    );
    let summary_line = closed
        .lines
        .iter()
        .find(|line| line.details.is_some())
        .expect("clickable summary");
    assert_eq!(summary_line.details, Some(doc.blocks[0].id));

    let id = doc.blocks[0].id;
    assert_eq!(doc.toggle_details(id), Some(true));
    let mut open_cache = HeightCache::new();
    let open = layout_with_heights(
        &mut fonts,
        &doc,
        &mut open_cache,
        &mut CodeBlockStyles::default(),
        0.0..2000.0,
        600.0,
        &theme,
        None,
    );
    assert!(
        open.lines
            .iter()
            .flat_map(|line| &line.fragments)
            .any(|fragment| fragment.text.contains("hidden body"))
    );
    assert!(open.total > closed.total);
}

#[test]
fn kbd_sup_sub_and_br_styles_are_applied() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("a <kbd>Ctrl</kbd> E<sup>2</sup> H<sub>2</sub>O<br>next\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
    let kbd = lines
        .iter()
        .flat_map(|line| &line.fragments)
        .find(|fragment| fragment.text.contains("Ctrl"))
        .expect("kbd fragment");
    assert!(kbd.style.kbd);
    assert_eq!(kbd.glyphs[0].color, theme.kbd_text);
    let kbd_line = lines
        .iter()
        .find(|line| line.fragments.iter().any(|f| f.style.kbd))
        .expect("kbd line");
    assert!(
        kbd_line
            .decorations
            .iter()
            .any(|decoration| decoration.color == theme.kbd_bg)
    );
    let sup = lines
        .iter()
        .flat_map(|line| &line.fragments)
        .find(|fragment| fragment.text == "2" && fragment.style.sup)
        .expect("superscript fragment");
    let sub = lines
        .iter()
        .flat_map(|line| &line.fragments)
        .find(|fragment| fragment.text == "2" && fragment.style.sub)
        .expect("subscript fragment");
    // Scaled glyphs sit above/below the baseline of the surrounding text.
    let normal = lines
        .iter()
        .flat_map(|line| &line.fragments)
        .find(|fragment| fragment.text.contains("H"))
        .and_then(|fragment| fragment.glyphs.first())
        .expect("normal glyph");
    assert!(sup.glyphs[0].y < normal.y);
    assert!(sub.glyphs[0].y > normal.y);
    assert!(
        lines
            .iter()
            .filter(|line| !line.fragments.is_empty())
            .count()
            >= 2,
        "hard break did not start a new line"
    );
}

#[test]
fn images_reserve_their_final_size_and_decode_asynchronously() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let dir = std::env::temp_dir().join(format!(
        "qmdv-image-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("pic.png");
    let mut buffer = image::RgbaImage::new(8, 4);
    for pixel in buffer.pixels_mut() {
        *pixel = image::Rgba([255, 0, 0, 255]);
    }
    image::DynamicImage::ImageRgba8(buffer)
        .save(&path)
        .expect("write png");

    let shared = crate::SharedImages::new(crate::DEFAULT_IMAGE_CACHE_BYTES);
    let media = MediaContext::new(dir.clone(), shared.clone());
    let doc = Document::parse("![red](pic.png)\n");
    let mut renderer = crate::Renderer::new();
    renderer.set_media(Some(media));
    let mut canvas = Canvas::new(400, 300);
    renderer.render(
        &mut fonts,
        crate::Frame {
            doc: &doc,
            scroll_y: 0.0,
            width: 400.0,
            height: 300.0,
            canvas: &mut canvas.as_mut(),
            theme: &theme,
        },
    );
    let snapshot = renderer.snapshot().expect("snapshot");
    let placement = snapshot
        .lines
        .iter()
        .find_map(|line| line.image.as_ref())
        .expect("image placement");
    assert_eq!(placement.state, ImageState::Loading);
    assert!((placement.w - 8.0).abs() < 0.5);
    assert!((placement.h - 4.0).abs() < 0.5);
    let requests = renderer.take_image_requests();
    assert_eq!(requests.len(), 1, "decode was not requested");
    let decoded = crate::media::decode_image(&requests[0]).expect("decode");
    shared.finish(requests[0].key.clone(), Ok(decoded));

    renderer.render(
        &mut fonts,
        crate::Frame {
            doc: &doc,
            scroll_y: 0.0,
            width: 400.0,
            height: 300.0,
            canvas: &mut canvas.as_mut(),
            theme: &theme,
        },
    );
    let placement = renderer
        .snapshot()
        .expect("snapshot")
        .lines
        .iter()
        .find_map(|line| line.image.clone())
        .expect("image placement");
    assert_eq!(placement.state, ImageState::Ready);
    assert_eq!(placement.image.as_ref().map(|image| image.width()), Some(8));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn remote_images_emit_requests_and_use_natural_dimensions_after_load() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let shared = crate::SharedImages::new(crate::DEFAULT_IMAGE_CACHE_BYTES);
    let media = MediaContext::new(PathBuf::from("."), shared.clone());
    let url = "https://example.com/badge.svg";
    let doc = Document::parse("![badge](https://example.com/badge.svg)\n");
    let mut renderer = crate::Renderer::new();
    renderer.set_media(Some(media));
    let mut canvas = Canvas::new(600, 400);
    renderer.render(
        &mut fonts,
        crate::Frame {
            doc: &doc,
            scroll_y: 0.0,
            width: 600.0,
            height: 400.0,
            canvas: &mut canvas.as_mut(),
            theme: &theme,
        },
    );
    let placement = renderer
        .snapshot()
        .expect("snapshot")
        .lines
        .iter()
        .find_map(|line| line.image.clone())
        .expect("image placement");
    assert_eq!(placement.state, ImageState::Loading);
    let requests = renderer.take_image_requests();
    assert_eq!(requests.len(), 1, "remote image request was not emitted");
    assert_eq!(
        requests[0].source,
        ImageSource::Remote(url.to_owned()),
        "request must carry the remote URL"
    );

    let request = requests[0].clone();
    let image = Arc::new(
        crate::image_cache::DecodedImage::new(100, 20, vec![255; 100 * 20 * 4])
            .expect("decoded image"),
    );
    shared.finish_remote_success(request.generation, &request.key, url, (100, 20), image);
    renderer.clear_layout();
    renderer.render(
        &mut fonts,
        crate::Frame {
            doc: &doc,
            scroll_y: 0.0,
            width: 600.0,
            height: 400.0,
            canvas: &mut canvas.as_mut(),
            theme: &theme,
        },
    );
    let placement = renderer
        .snapshot()
        .expect("snapshot")
        .lines
        .iter()
        .find_map(|line| line.image.clone())
        .expect("image placement");
    assert_eq!(placement.state, ImageState::Ready);
    assert!((placement.w - 100.0).abs() < 0.5, "w={}", placement.w);
    assert!((placement.h - 20.0).abs() < 0.5, "h={}", placement.h);
    assert_eq!(
        placement.image.as_ref().map(|image| image.width()),
        Some(100)
    );
    assert!(
        renderer.take_image_requests().is_empty(),
        "loaded remote image was requested again"
    );
}

#[test]
fn remote_images_disabled_render_placeholder_without_requests() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let shared = crate::SharedImages::new(crate::DEFAULT_IMAGE_CACHE_BYTES);
    let mut media = MediaContext::new(PathBuf::from("."), shared);
    media.load_remote_images = false;
    let doc = Document::parse("![badge](https://example.com/badge.svg)\n");
    let mut renderer = crate::Renderer::new();
    renderer.set_media(Some(media));
    let mut canvas = Canvas::new(600, 400);
    renderer.render(
        &mut fonts,
        crate::Frame {
            doc: &doc,
            scroll_y: 0.0,
            width: 600.0,
            height: 400.0,
            canvas: &mut canvas.as_mut(),
            theme: &theme,
        },
    );
    let snapshot = renderer.snapshot().expect("snapshot");
    let image_line = snapshot
        .lines
        .iter()
        .find(|line| line.image.is_some())
        .expect("image line");
    let placement = image_line.image.as_ref().expect("placement");
    assert_eq!(placement.state, ImageState::Remote);
    assert!(
        image_line
            .fragments
            .iter()
            .any(|fragment| fragment.text.contains("リモート画像は無効")),
        "disabled caption missing: {:?}",
        image_line.fragments
    );
    assert!(renderer.take_image_requests().is_empty());
}

#[test]
fn nested_remote_badge_images_inside_links_emit_requests() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let shared = crate::SharedImages::new(crate::DEFAULT_IMAGE_CACHE_BYTES);
    let media = MediaContext::new(PathBuf::from("."), shared);
    let doc = Document::parse(
        "[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)\n",
    );
    let mut renderer = crate::Renderer::new();
    renderer.set_media(Some(media));
    let mut canvas = Canvas::new(600, 400);
    renderer.render(
        &mut fonts,
        crate::Frame {
            doc: &doc,
            scroll_y: 0.0,
            width: 600.0,
            height: 400.0,
            canvas: &mut canvas.as_mut(),
            theme: &theme,
        },
    );
    let placement = renderer
        .snapshot()
        .expect("snapshot")
        .lines
        .iter()
        .find_map(|line| line.image.clone())
        .expect("nested badge image placement");
    assert_eq!(placement.state, ImageState::Loading);
    let requests = renderer.take_image_requests();
    assert_eq!(requests.len(), 1, "nested badge image was not requested");
    assert_eq!(
        requests[0].source,
        ImageSource::Remote("https://img.shields.io/badge/License-MIT-green.svg".to_owned())
    );
}

#[test]
fn image_placeholder_height_matches_the_measured_total() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("![missing alt](no-such-image.png)\n");
    let layout = layout_lines(&mut fonts, &doc, 0.0..600.0, 400.0, &theme);
    let image_line = layout
        .iter()
        .find(|line| line.image.is_some())
        .expect("image line");
    let placement = image_line.image.as_ref().unwrap();
    assert!(matches!(
        placement.state,
        ImageState::Error | ImageState::Unsupported
    ));
    assert!(image_line.height >= placement.h);
    assert!(
        image_line
            .fragments
            .iter()
            .any(|f| f.text.contains("no-such-image")
                || f.text.contains("missing alt")
                || f.text.contains("画像"))
    );
    let estimated = content_height(&doc, 400.0, &theme);
    let layout_total: f32 = layout.iter().map(|line| line.height).sum();
    assert!(
        (estimated - layout_total).abs() < theme.block_gap + 1.0,
        "estimate {estimated} vs layout {layout_total}"
    );
}

/// Count the horizontal 1px grid lines (the table's top + per-row bottom
/// separators) in a laid-out table.
fn horizontal_table_lines(lines: &[Line]) -> Vec<f32> {
    let mut y: Vec<f32> = lines
        .iter()
        .flat_map(|line| {
            line.decorations
                .iter()
                .filter(|decoration| decoration.h <= 1.5 && decoration.w > 40.0)
                .map(move |decoration| line.y + decoration.y)
        })
        .collect();
    y.sort_by(|a, b| a.partial_cmp(b).unwrap());
    y.dedup_by(|a, b| (*a - *b).abs() < 0.5);
    y
}

#[test]
fn every_table_row_draws_its_bottom_border() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    // A row whose columns wrap differently must still produce one bottom
    // separator per row: the shortest column no longer ends at row_bottom.
    let doc = Document::parse(
        "| a | b |\n| - | - |\n| one | short |\n| this cell has enough words to wrap into several visual lines | x |\n",
    );
    let lines = layout_lines(&mut fonts, &doc, 0.0..2000.0, 220.0, &theme);
    let separators = horizontal_table_lines(&lines);
    // Top edge + one bottom edge for each of the three rows.
    assert_eq!(
        separators.len(),
        4,
        "expected 4 horizontal rules, got {separators:?}"
    );
}

#[test]
fn fully_empty_table_rows_keep_their_band_and_separator() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("| a | b |\n| - | - |\n|  |  |\n");
    let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
    // The empty body row still contributes a line (with the grid/bottom
    // separator) between the header and the table's bottom edge.
    let separators = horizontal_table_lines(&lines);
    assert!(separators.len() >= 3, "empty row dropped: {separators:?}");
    assert!(
        lines.iter().any(|line| line.x_range.is_none()
            && line.fragments.is_empty()
            && !line.decorations.is_empty()),
        "empty row carrier missing"
    );
}

#[test]
fn block_images_honour_the_paragraph_alignment() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let left = layout_lines(
        &mut fonts,
        &Document::parse("![alt](x.png)\n"),
        0.0..600.0,
        600.0,
        &theme,
    );
    let left_x = left
        .iter()
        .find_map(|line| line.image.as_ref().map(|p| p.x))
        .expect("image");
    assert!((left_x - theme.margin).abs() < 0.5);

    let centered = layout_lines(
        &mut fonts,
        &Document::parse("<p align=\"center\">![alt](x.png)</p>\n"),
        0.0..600.0,
        600.0,
        &theme,
    );
    let placement = centered
        .iter()
        .find_map(|line| line.image.clone())
        .expect("centered image");
    assert!(
        placement.x > left_x + 40.0,
        "centered image not shifted: {} vs {}",
        placement.x,
        left_x
    );
    let content_width = 600.0 - theme.margin * 2.0;
    let expected = theme.margin + (content_width - placement.w) * 0.5;
    assert!((placement.x - expected).abs() < 1.5);
}

#[test]
fn nested_sup_and_sub_restore_both_flags() {
    let doc = Document::parse("<sup>a<sub>b</sub>c</sup>\n");
    let BlockKind::Paragraph { inlines, .. } = &doc.blocks[0].kind else {
        panic!("expected paragraph");
    };
    let runs = flatten(inlines, false);
    let style_of = |needle: &str| {
        runs.iter()
            .find(|run| run.text.contains(needle))
            .map(|run| run.style)
            .expect("run")
    };
    assert!(style_of("a").sup && !style_of("a").sub);
    assert!(style_of("b").sub && !style_of("b").sup);
    // The outer <sup> is restored after the nested <sub> closes.
    assert!(style_of("c").sup && !style_of("c").sub);
}

// --- Wave 3: horizontal scroll regions & wrap toggle ---

#[test]
fn scroll_mode_table_registers_a_wide_hscroll_region() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let long = "a fairly long prose sentence that should wrap inside one capped column";
    let doc = Document::parse(&format!(
        "| first column | second column | third column | fourth column |\n\
         | - | - | - | - |\n\
         | {long} | {long} | {long} | {long} |\n"
    ));
    let width = 320.0;
    let mut cache = HeightCache::new();
    let mut styles = CodeBlockStyles::default();
    let scroll = layout_with_wrap(
        &mut fonts,
        &doc,
        &mut cache,
        &mut styles,
        0.0..2000.0,
        width,
        &theme,
        None,
        false,
    );
    assert_eq!(scroll.h_regions.len(), 1, "wide table should scroll");
    let region = scroll.h_regions[0];
    assert_eq!(region.id, doc.blocks[0].id);
    assert!(region.content_width > region.width);
    assert!(region.max_scroll > 0.0);
    assert!((region.max_scroll - (region.content_width - region.width)).abs() < 0.01);
    assert_eq!(region.scroll_x, 0.0);
    let table_lines: Vec<&Line> = scroll
        .lines
        .iter()
        .filter(|line| line.h_region == Some(region.id))
        .collect();
    assert!(!table_lines.is_empty(), "table lines should be tagged");
    // Boundaries extend past the viewport: columns were not crushed.
    let rightmost = table_lines
        .iter()
        .flat_map(|line| &line.decorations)
        .filter(|decoration| decoration.w <= 1.5 && decoration.h > 3.0)
        .map(|decoration| decoration.x)
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        rightmost > region.x + region.width,
        "table grid {rightmost} should extend past viewport {}",
        region.x + region.width
    );
    // Individual columns are capped so a huge prose cell still wraps.
    let cap = 420.0 * (theme.base_font_size / 16.0).clamp(0.5, 4.0) + 0.5;
    for line in &table_lines {
        if let Some((left, right)) = line.x_range {
            assert!(
                right - left <= cap,
                "column {} exceeds cap {cap}",
                right - left
            );
        }
    }

    // Wrap mode uses the fitting solver and registers no scroll region.
    let mut cache = HeightCache::new();
    let mut styles = CodeBlockStyles::default();
    let wrapped = layout_with_wrap(
        &mut fonts,
        &doc,
        &mut cache,
        &mut styles,
        0.0..2000.0,
        width,
        &theme,
        None,
        true,
    );
    assert!(wrapped.h_regions.is_empty());
    let max_right = wrapped
        .lines
        .iter()
        .flat_map(|line| &line.decorations)
        .filter(|decoration| decoration.w <= 1.5 && decoration.h > 3.0)
        .map(|decoration| decoration.x)
        .fold(f32::NEG_INFINITY, f32::max);
    let area_right = theme.margin + (width - theme.margin * 2.0);
    assert!(
        max_right <= area_right + 1.0,
        "wrapped table grid {max_right} should fit {area_right}"
    );
}

#[test]
fn scroll_and_wrap_modes_for_markdown_code_blocks() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let long = "let very_long = \"日本語の文字列と box ────────▶ テスト\";";
    let doc = Document::parse(&format!("```rust\n{long}\n```\n"));
    let width = 240.0;
    let mut cache = HeightCache::new();
    let mut styles = CodeBlockStyles::default();
    let scroll = layout_with_wrap(
        &mut fonts,
        &doc,
        &mut cache,
        &mut styles,
        0.0..1000.0,
        width,
        &theme,
        None,
        false,
    );
    assert_eq!(scroll.h_regions.len(), 1, "long code block should scroll");
    let region = scroll.h_regions[0];
    assert_eq!(region.id, doc.blocks[0].id);
    assert!(region.content_width > region.width);
    assert!(region.max_scroll > 0.0);
    let code_rows: Vec<&Line> = scroll
        .lines
        .iter()
        .filter(|line| line.fragments.iter().any(|f| f.style.code))
        .collect();
    assert_eq!(code_rows.len(), 1);
    assert_eq!(code_rows[0].h_region, Some(region.id));
    // The header stays anchored (not part of the scroll region).
    let header = scroll
        .lines
        .iter()
        .find(|line| line.code_copy.is_some())
        .expect("code header");
    assert_eq!(header.h_region, None);

    let mut cache = HeightCache::new();
    let mut styles = CodeBlockStyles::default();
    let wrapped = layout_with_wrap(
        &mut fonts,
        &doc,
        &mut cache,
        &mut styles,
        0.0..1000.0,
        width,
        &theme,
        None,
        true,
    );
    assert!(wrapped.h_regions.is_empty(), "wrap mode never scrolls");
    let wrapped_rows: Vec<&Line> = wrapped
        .lines
        .iter()
        .filter(|line| line.fragments.iter().any(|f| f.style.code))
        .collect();
    assert!(wrapped_rows.len() > 1, "long code line should wrap");
    assert!(wrapped_rows.iter().all(|line| line.h_region.is_none()));
    let area_right = theme.margin + (width - theme.margin * 2.0);
    for line in &wrapped_rows {
        for fragment in &line.fragments {
            for glyph in &fragment.glyphs {
                assert!(
                    glyph.x as f32 + glyph.w <= area_right + 0.5,
                    "wrapped glyph at {}..{} exceeds {area_right}",
                    glyph.x,
                    glyph.x as f32 + glyph.w
                );
            }
        }
    }
}

#[test]
fn unwrapped_code_block_without_overflow_does_not_scroll() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let cell_w = fonts.mono_cell_width(theme.base_font_size);
    assert!(cell_w > 0.0);
    let max_cells = 20usize;
    let line = "x".repeat(max_cells);
    let doc = Document::parse(&format!("```\n{line}\n```\n"));
    let raw_width = max_cells as f32 * cell_w;
    // Content area is only 6 px wider than the text (within the old 12 px
    // scroll padding), so no horizontal scroll region should be created.
    let width = raw_width + theme.margin * 2.0 + 6.0;
    let mut cache = HeightCache::new();
    let mut styles = CodeBlockStyles::default();
    let output = layout_with_wrap(
        &mut fonts,
        &doc,
        &mut cache,
        &mut styles,
        0.0..1000.0,
        width,
        &theme,
        None,
        false,
    );
    assert!(
        output.h_regions.is_empty(),
        "code that fits must not create a horizontal scrollbar"
    );
    assert!((content_width(width, &theme) - (raw_width + 6.0)).abs() < 0.5);
}

#[test]
fn code_block_metrics_are_cached_across_frames() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let text = "let value = compute(some_argument, another_argument);\n".repeat(600);
    let doc = Document::parse(&format!("```rust\n{text}```\n"));
    let width = 360.0;
    let mut cache = HeightCache::new();
    let mut styles = CodeBlockStyles::default();
    layout_with_wrap(
        &mut fonts,
        &doc,
        &mut cache,
        &mut styles,
        0.0..400.0,
        width,
        &theme,
        None,
        false,
    );
    let unwrapped_builds = cache.code_metric_builds;
    assert_eq!(unwrapped_builds, 1, "unwrapped metrics built once");
    // Scrolling reuses the cached max display cells without rescanning.
    layout_with_wrap(
        &mut fonts,
        &doc,
        &mut cache,
        &mut styles,
        5_000.0..5_400.0,
        width,
        &theme,
        None,
        false,
    );
    assert_eq!(
        cache.code_metric_builds, unwrapped_builds,
        "unwrapped code block was rescanned while scrolling"
    );

    // Wrapped metrics (total rows + per-line cumulative rows) are cached
    // too, so only the visible rows are touched after the first pass.
    layout_with_wrap(
        &mut fonts,
        &doc,
        &mut cache,
        &mut styles,
        0.0..400.0,
        width,
        &theme,
        None,
        true,
    );
    let wrapped_builds = cache.code_metric_builds;
    assert_eq!(wrapped_builds, unwrapped_builds + 1);
    layout_with_wrap(
        &mut fonts,
        &doc,
        &mut cache,
        &mut styles,
        2_000.0..2_400.0,
        width,
        &theme,
        None,
        true,
    );
    assert_eq!(
        cache.code_metric_builds, wrapped_builds,
        "wrapped code block was rescanned while scrolling"
    );

    // A width change invalidates the cache and rebuilds once.
    layout_with_wrap(
        &mut fonts,
        &doc,
        &mut cache,
        &mut styles,
        0.0..400.0,
        width + 60.0,
        &theme,
        None,
        true,
    );
    assert_eq!(cache.code_metric_builds, wrapped_builds + 1);
}

#[test]
fn wrapped_code_estimate_matches_render_with_tabs_and_measured_cell() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let measured = fonts.mono_cell_width(theme.base_font_size);
    let code = "a\tb\nabc\tdef\n日本語\tx\n";
    let doc = Document::parse(&format!("```\n{code}```\n"));
    // Pick a width whose inner content is exactly 3 cells so a raw tab
    // (treated as one 4-cell atom) would wrap differently from the
    // tab-expanded spaces.
    let inner_width = 3.0 * measured;
    let width = inner_width + theme.margin * 2.0;
    let mut cache = HeightCache::new();
    let mut styles = CodeBlockStyles::default();
    let rendered = layout_with_wrap(
        &mut fonts,
        &doc,
        &mut cache,
        &mut styles,
        0.0..4000.0,
        width,
        &theme,
        None,
        true,
    );
    let block = &doc.blocks[0];
    let estimated_block = estimate_block_height_with_cell_width(
        block,
        content_width(width, &theme),
        &theme,
        None,
        true,
        Some(measured),
    );
    assert!(
        (rendered.total - estimated_block).abs() <= 0.01,
        "rendered height {} != estimated {estimated_block}",
        rendered.total
    );
    let estimated_doc =
        estimate_document_height_with_cell_width(&doc, width, &theme, None, true, Some(measured));
    assert!(
        (estimated_doc - rendered.total).abs() <= 0.01,
        "document estimate {estimated_doc} != rendered {}",
        rendered.total
    );
    let max_cells = ((content_width(width, &theme) / measured).floor() as usize).max(1);
    let expected_rows: usize = code
        .split_inclusive('\n')
        .map(|line| {
            let display = qmdv_core::lines::expand_tabs(line.trim_end_matches('\n'), TAB_WIDTH);
            crate::code::wrapped_row_count(&display, max_cells)
        })
        .sum::<usize>()
        .max(1);
    let line_height = theme.line_height_for(theme.base_font_size);
    let expected = theme.block_gap + line_height * (expected_rows + 1) as f32;
    assert!(
        (estimated_block - expected).abs() <= 0.01,
        "estimate {estimated_block} != tab-expanded rows formula {expected}"
    );
}

#[test]
fn estimates_respect_the_wrap_mode_for_code_blocks() {
    let theme = Theme::light();
    let doc = Document::parse(&format!("```\n{}\n```\n", "x".repeat(500)));
    let wrapped = estimate_document_height(&doc, 200.0, &theme, None, true);
    let unwrapped = estimate_document_height(&doc, 200.0, &theme, None, false);
    assert!(
        wrapped > unwrapped,
        "wrapped code estimate {wrapped} should exceed unwrapped {unwrapped}"
    );
    let inner_width = content_width(200.0, &theme);
    let block = &doc.blocks[0];
    let block_wrapped = estimate_block_height(block, inner_width, &theme, None, true);
    let block_unwrapped = estimate_block_height(block, inner_width, &theme, None, false);
    assert!(block_wrapped > block_unwrapped);
    assert!(block_unwrapped > 0.0);
}

#[test]
fn wide_table_estimates_respect_scroll_mode_column_caps() {
    let theme = Theme::light();
    let long = "a fairly long prose sentence that should wrap inside one capped column";
    let doc = Document::parse(&format!(
        "| first column | second column | third column | fourth column |\n\
         | - | - | - | - |\n\
         | {long} | {long} | {long} | {long} |\n"
    ));
    let width = 320.0;
    let inner_width = content_width(width, &theme);
    let block = &doc.blocks[0];
    let wrapped = estimate_block_height(block, inner_width, &theme, None, true);
    let unwrapped = estimate_block_height(block, inner_width, &theme, None, false);
    assert!(
        wrapped > unwrapped,
        "scroll-mode table estimate {unwrapped} should be shorter than wrapped {wrapped}"
    );
    assert!(unwrapped > 0.0);
    let wrapped_doc = content_height_with_options(&doc, width, &theme, None, true);
    let unwrapped_doc = content_height_with_options(&doc, width, &theme, None, false);
    assert!(wrapped_doc > unwrapped_doc);
}

#[test]
fn unwrapped_code_block_tab_width_matches_the_cell_grid() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    // Box-drawing "──" is two cells wide total, so the tab advances to
    // column 4 (two spaces) and the row is 5 cells wide, not 7.
    let doc = Document::parse("```\n──\tX\n```\n");
    let width = 80.0;
    let mut cache = HeightCache::new();
    let mut styles = CodeBlockStyles::default();
    let layout = layout_with_wrap(
        &mut fonts,
        &doc,
        &mut cache,
        &mut styles,
        0.0..1000.0,
        width,
        &theme,
        None,
        false,
    );
    let region = layout
        .h_regions
        .first()
        .expect("tabbed code row should scroll horizontally");
    let row = layout
        .lines
        .iter()
        .find(|line| line.h_region == Some(region.id))
        .expect("code row");
    let right = row
        .fragments
        .iter()
        .flat_map(|fragment| &fragment.glyphs)
        .map(|glyph| glyph.x as f32 + glyph.w - region.x)
        .fold(0.0f32, f32::max);
    assert!(
        right <= region.content_width + 0.5,
        "row glyphs end at {right} but the scroll region is only {} wide",
        region.content_width
    );
}

#[test]
fn page_layout_modes_compute_widths_offsets_and_document_scroll() {
    let theme = Theme::light();
    let auto = page_layout(1200.0, &theme, PageWidthMode::Auto);
    assert_eq!(auto.content_width, 1200.0);
    assert_eq!(auto.offset_x, 0.0);
    assert_eq!(auto.max_h_scroll, 0.0);

    let readable = page_layout(1200.0, &theme, PageWidthMode::Readable);
    assert_eq!(readable.content_width, PAGE_FIXED_WIDTH);
    assert_eq!(readable.offset_x, (1200.0 - PAGE_FIXED_WIDTH) * 0.5);
    assert_eq!(readable.max_h_scroll, 0.0);

    let narrow_readable = page_layout(600.0, &theme, PageWidthMode::Readable);
    assert_eq!(narrow_readable.content_width, 600.0);
    assert_eq!(narrow_readable.offset_x, 0.0);

    let fixed = page_layout(600.0, &theme, PageWidthMode::FixedScroll);
    assert_eq!(fixed.content_width, PAGE_FIXED_WIDTH);
    assert_eq!(fixed.offset_x, 0.0);
    assert_eq!(fixed.max_h_scroll, PAGE_FIXED_WIDTH - 600.0);

    let wide_fixed = page_layout(1200.0, &theme, PageWidthMode::FixedScroll);
    assert_eq!(wide_fixed.content_width, 1200.0);
    assert_eq!(wide_fixed.max_h_scroll, 0.0);

    // The fixed width follows the base font size (2x => 1760px).
    let mut scaled = Theme::light();
    scaled.base_font_size = 32.0;
    let scaled_fixed = page_layout(600.0, &scaled, PageWidthMode::FixedScroll);
    assert_eq!(scaled_fixed.content_width, PAGE_FIXED_WIDTH * 2.0);
}

#[test]
fn hard_breaks_renders_soft_breaks_as_real_line_breaks() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let doc = Document::parse("alpha\nbeta\n");
    let mut soft_cache = HeightCache::new();
    let soft = layout_with_wrap_scrolled(
        &mut fonts,
        &doc,
        &mut soft_cache,
        &mut CodeBlockStyles::default(),
        0.0..1000.0,
        400.0,
        &theme,
        None,
        true,
        &HashMap::new(),
        PageWidthMode::Auto,
        false,
    );
    let soft_text: Vec<String> = soft
        .lines
        .iter()
        .filter(|line| !line.fragments.is_empty())
        .map(|line| {
            line.fragments
                .iter()
                .map(|fragment| fragment.text.as_str())
                .collect::<String>()
        })
        .collect();
    assert_eq!(soft_text, vec!["alpha beta".to_owned()]);

    let mut hard_cache = HeightCache::new();
    let hard = layout_with_wrap_scrolled(
        &mut fonts,
        &doc,
        &mut hard_cache,
        &mut CodeBlockStyles::default(),
        0.0..1000.0,
        400.0,
        &theme,
        None,
        true,
        &HashMap::new(),
        PageWidthMode::Auto,
        true,
    );
    let hard_text: Vec<String> = hard
        .lines
        .iter()
        .filter(|line| !line.fragments.is_empty())
        .map(|line| {
            line.fragments
                .iter()
                .map(|fragment| fragment.text.as_str())
                .collect::<String>()
        })
        .collect();
    assert_eq!(hard_text, vec!["alpha".to_owned(), "beta".to_owned()]);
    assert!(
        hard.total > soft.total,
        "hard breaks ({}) must be taller than soft breaks ({})",
        hard.total,
        soft.total
    );

    let soft_estimate = estimate_document_height_with_options(
        &doc,
        400.0,
        &theme,
        None,
        true,
        None,
        PageWidthMode::Auto,
        false,
    );
    let hard_estimate = estimate_document_height_with_options(
        &doc,
        400.0,
        &theme,
        None,
        true,
        None,
        PageWidthMode::Auto,
        true,
    );
    assert!(hard_estimate > soft_estimate);
}

#[test]
fn hard_break_paragraph_estimate_keeps_breaks_when_hard_breaks_is_off() {
    let Some(mut fonts) = fonts() else {
        return;
    };
    let theme = Theme::light();
    let width = 320.0;
    let doc = Document::parse("first line<br>second line<br><br>third line\n");
    let inner_width = content_width(width, &theme);
    let estimate = estimate_block_height_with_options(
        &doc.blocks[0],
        inner_width,
        &theme,
        None,
        true,
        None,
        false,
    );
    let mut cache = HeightCache::new();
    let rendered = layout_with_wrap_scrolled(
        &mut fonts,
        &doc,
        &mut cache,
        &mut CodeBlockStyles::default(),
        0.0..1000.0,
        width,
        &theme,
        None,
        true,
        &HashMap::new(),
        PageWidthMode::Auto,
        false,
    );
    let line_height = theme.line_height_for(theme.base_font_size);
    // `first line`, `second line`, an interior blank line, `third line`.
    let expected = 4.0 * line_height + theme.block_gap;
    assert!(
        (estimate - expected).abs() < 0.01,
        "hard breaks must estimate 4 lines: estimate {estimate}, expected {expected}"
    );
    assert!(
        (estimate - rendered.total).abs() < 0.5,
        "paragraph estimate {estimate} != rendered {}",
        rendered.total
    );
}

#[test]
fn inline_break_segments_follow_hard_break_rules() {
    let text = |value: &str| Inline::Text(value.into());
    let hard = vec![text("aaaa"), Inline::HardBreak, text("bb")];
    assert_eq!(inline_unit_segments(&hard, false), vec![4, 2]);
    assert_eq!(inline_unit_segments(&hard, true), vec![4, 2]);
    assert_eq!(inline_units(&hard, false), 4, "widest segment, not sum");
    let soft = vec![text("aa"), Inline::SoftBreak, text("bb")];
    assert_eq!(
        inline_unit_segments(&soft, false),
        vec![5],
        "soft break is a space unless hard_breaks is enabled"
    );
    assert_eq!(inline_unit_segments(&soft, true), vec![2, 2]);
    let empty = vec![text("aa"), Inline::HardBreak, Inline::HardBreak, text("bb")];
    assert_eq!(inline_unit_segments(&empty, false), vec![2, 0, 2]);
}

#[test]
fn table_estimate_uses_widest_hard_break_segment_per_cell() {
    let theme = Theme::light();
    let text = |value: &str| Inline::Text(value.into());
    let header = vec![vec![
        vec![text("aaaa"), Inline::HardBreak, text("bbbb")],
        vec![text("xxxxxxx")],
    ]];
    let rows = vec![vec![
        vec![text("cccccccc")],
        vec![
            text("a"),
            Inline::HardBreak,
            text("b"),
            Inline::HardBreak,
            text("c"),
        ],
    ]];
    let width = 1000.0;
    let line_height = theme.line_height_for(theme.base_font_size);
    let pad_y = theme.table_pad_y();
    // Header: 2 lines (hard-break cell) x 1; body: 3 lines (second
    // column) x 1. Summing the first cell's segments would inflate its
    // natural width and change the table's line count.
    let expected = 5.0 * line_height + 4.0 * pad_y;
    for hard_breaks in [false, true] {
        let estimated = estimate_table_height(&header, &rows, width, &theme, true, hard_breaks);
        assert!(
            (estimated - expected).abs() < 0.01,
            "table estimate {estimated} != {expected} (hard_breaks={hard_breaks})"
        );
    }
}
