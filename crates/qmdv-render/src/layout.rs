//! Document layout: turns a [`Document`] into vertically stacked visual lines
//! with styled text fragments and glyph rasterization keys.
//!
//! The layout is virtual-scrolling aware: only blocks overlapping the
//! requested viewport range are shaped. Blocks outside the range are skipped
//! using cheap height estimates.

use std::ops::Range;

use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, Wrap};
use qmdv_core::doc::{Block, BlockKind, Document, Inline};

use crate::fonts::Fonts;
use crate::theme::{Color, Theme};

/// Horizontal indent applied per list/quote nesting level.
const INDENT_STEP: f32 = 24.0;
/// Vertical overscan (extra margin) applied around the viewport.
const OVERSCAN_LINES: f32 = 2.0;

/// Style flags of a text fragment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: bool,
}

/// A single rasterizable glyph.
#[derive(Debug, Clone)]
pub struct Glyph {
    /// cosmic-text cache key used to rasterize this glyph.
    pub cache_key: cosmic_text::CacheKey,
    /// Integer pixel X position in document logical coordinates.
    pub x: i32,
    /// Integer pixel Y position in document logical coordinates.
    pub y: i32,
    pub color: Color,
    /// Advance width in logical pixels (for strikethrough).
    pub w: f32,
    /// Font size in logical pixels (for strikethrough placement).
    pub font_size: f32,
    /// Whether this glyph is part of a strikethrough span.
    pub strike: bool,
}

/// A styled run of text within a visual line.
#[derive(Debug, Clone)]
pub struct Fragment {
    pub text: String,
    pub style: TextStyle,
    pub glyphs: Vec<Glyph>,
}

/// A list-marker (bullet / number / checkbox) attached to the first visual
/// line of a list item.
#[derive(Debug, Clone)]
pub struct Marker {
    pub text: String,
    pub x: f32,
    pub glyphs: Vec<Glyph>,
}

/// A vertical quote bar drawn to the left of a block quote line.
#[derive(Debug, Clone, Copy)]
pub struct LeftBar {
    pub x: f32,
    pub thickness: f32,
    pub color: Color,
}

/// A single visual line ready to be drawn.
#[derive(Debug, Clone)]
pub struct Line {
    /// Top Y in document logical coordinates.
    pub y: f32,
    pub height: f32,
    /// Left content indent.
    pub x: f32,
    pub fragments: Vec<Fragment>,
    /// Full-width background (code blocks).
    pub background: Option<Color>,
    pub left_bar: Option<LeftBar>,
    /// Draw a horizontal rule through this line.
    pub rule: bool,
    pub marker: Option<Marker>,
}

/// An internal styled text run (post-flatten).
struct Run {
    text: String,
    style: TextStyle,
}

/// Layout context threaded through recursive layout calls.
struct Ctx<'a, 'b> {
    fonts: &'a mut Fonts,
    theme: &'b Theme,
    y_range: Range<f32>,
}

/// A rectangular layout area in logical document coordinates.
#[derive(Debug, Clone, Copy)]
struct Area {
    x: f32,
    y: f32,
    width: f32,
}

/// Text shaping parameters for a block.
#[derive(Debug, Clone, Copy)]
struct TextSpec {
    font_size: f32,
    color: Color,
}

/// Lay out only the blocks overlapping `y_range` at the given viewport width.
///
/// This is the stateless entry point: block heights above the viewport are
/// estimated. For exact cumulative heights across frames, use [`crate::Renderer`],
/// which caches measured block heights.
pub fn layout_lines(
    fonts: &mut Fonts,
    doc: &Document,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
) -> Vec<Line> {
    let content_width = content_width(width, theme);
    let mut heights = estimate_all(doc, content_width, theme);
    layout_with_heights(fonts, doc, &mut heights, y_range, width, theme)
}

/// Total estimated height of the document at the given viewport width
/// (suitable for scroll clamping).
pub fn content_height(doc: &Document, width: f32, theme: &Theme) -> f32 {
    let content_width = content_width(width, theme);
    doc.blocks
        .iter()
        .map(|b| estimate_block_height(b, content_width, theme))
        .sum()
}

/// Lay out visible blocks, using (and updating) a per-block height cache.
pub(crate) fn layout_with_heights(
    fonts: &mut Fonts,
    doc: &Document,
    heights: &mut Vec<f32>,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
) -> Vec<Line> {
    let content_width = content_width(width, theme);
    if heights.len() != doc.blocks.len() {
        *heights = estimate_all(doc, content_width, theme);
    }
    let overscan = overscan(theme);
    let mut out = Vec::new();
    let mut y = 0.0;
    for (i, block) in doc.blocks.iter().enumerate() {
        let h = heights[i];
        if y + h < y_range.start - overscan {
            y += h;
            continue;
        }
        if y > y_range.end + overscan {
            break;
        }
        let mut ctx = Ctx {
            fonts: &mut *fonts,
            theme,
            y_range: y_range.clone(),
        };
        let area = Area {
            x: theme.margin,
            y,
            width: content_width,
        };
        let real_h = layout_block(&mut ctx, block, area, &mut out);
        heights[i] = real_h;
        y += real_h;
    }
    out
}

/// Estimate the height of every top-level block (cheap, no shaping).
fn estimate_all(doc: &Document, content_width: f32, theme: &Theme) -> Vec<f32> {
    doc.blocks
        .iter()
        .map(|b| estimate_block_height(b, content_width, theme))
        .collect()
}

fn content_width(width: f32, theme: &Theme) -> f32 {
    (width - theme.margin * 2.0).max(1.0)
}

fn overscan(theme: &Theme) -> f32 {
    theme.line_height_for(theme.base_font_size) * OVERSCAN_LINES
}

/// Layout a single block, pushing visible lines into `out` and returning the
/// block's real total height.
fn layout_block(ctx: &mut Ctx, block: &Block, area: Area, out: &mut Vec<Line>) -> f32 {
    match &block.kind {
        BlockKind::Heading { level, inlines } => {
            let font_size = ctx.theme.heading_font_size(*level);
            shape_runs(
                ctx,
                &flatten(inlines),
                area,
                TextSpec {
                    font_size,
                    color: ctx.theme.heading,
                },
                out,
            )
        }
        BlockKind::Paragraph { inlines } => shape_runs(
            ctx,
            &flatten(inlines),
            area,
            TextSpec {
                font_size: ctx.theme.base_font_size,
                color: ctx.theme.text,
            },
            out,
        ),
        BlockKind::List {
            ordered,
            start,
            items,
        } => layout_list(ctx, *ordered, *start, items, area, out),
        BlockKind::Quote { blocks } => layout_quote(ctx, blocks, area, out),
        BlockKind::CodeBlock { text, .. } => layout_code_block(ctx, text, area, out),
        BlockKind::Rule => {
            let height = ctx.theme.line_height_for(ctx.theme.base_font_size);
            push_line(
                out,
                Line {
                    y: area.y,
                    height,
                    x: area.x,
                    fragments: Vec::new(),
                    background: None,
                    left_bar: None,
                    rule: true,
                    marker: None,
                },
                &ctx.y_range,
            );
            height
        }
        BlockKind::RawHtml { text } => shape_plain_text(
            ctx,
            text,
            area,
            TextSpec {
                font_size: ctx.theme.base_font_size,
                color: ctx.theme.text,
            },
            out,
        ),
        BlockKind::Table { rows, .. } => {
            // MVP: render table rows as pipe-separated text (alignment in Phase 3).
            let text = rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|cell| inline_text(cell))
                        .collect::<Vec<_>>()
                        .join(" | ")
                })
                .collect::<Vec<_>>()
                .join("\n");
            shape_plain_text(
                ctx,
                &text,
                area,
                TextSpec {
                    font_size: ctx.theme.base_font_size,
                    color: ctx.theme.text,
                },
                out,
            )
        }
    }
}

/// Layout a list, virtualizing across items using height estimates.
fn layout_list(
    ctx: &mut Ctx,
    ordered: bool,
    start: u64,
    items: &[qmdv_core::doc::ListItem],
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let item_x = area.x + INDENT_STEP;
    let item_width = (area.width - INDENT_STEP).max(1.0);
    let overscan = overscan(ctx.theme);
    let mut cur_y = area.y;
    let mut number = start;
    for item in items {
        let est = item
            .blocks
            .iter()
            .map(|b| estimate_block_height(b, item_width, ctx.theme))
            .sum::<f32>();
        if cur_y + est < ctx.y_range.start - overscan {
            cur_y += est;
            number += 1;
            continue;
        }
        if cur_y > ctx.y_range.end + overscan {
            break;
        }
        let before = out.len();
        let h = layout_blocks(
            ctx,
            &item.blocks,
            Area {
                x: item_x,
                y: cur_y,
                width: item_width,
            },
            out,
        );
        let marker_text = marker_text(ordered, number, item.checked);
        let first_y = out.get(before).map(|l| l.y).unwrap_or(cur_y);
        let marker = Marker {
            text: marker_text.clone(),
            x: area.x,
            glyphs: shape_marker(
                ctx,
                &marker_text,
                area.x,
                first_y,
                TextSpec {
                    font_size: ctx.theme.base_font_size,
                    color: ctx.theme.marker,
                },
            ),
        };
        if let Some(first) = out.get_mut(before) {
            first.marker = Some(marker);
        }
        cur_y += h;
        number += 1;
    }
    cur_y - area.y
}

/// Layout a block quote, virtualizing across inner blocks.
fn layout_quote(ctx: &mut Ctx, blocks: &[Block], area: Area, out: &mut Vec<Line>) -> f32 {
    let inner_x = area.x + INDENT_STEP;
    let inner_width = (area.width - INDENT_STEP).max(1.0);
    let before = out.len();
    let h = layout_blocks(
        ctx,
        blocks,
        Area {
            x: inner_x,
            y: area.y,
            width: inner_width,
        },
        out,
    );
    let bar = LeftBar {
        x: (area.x + 8.0).max(0.0),
        thickness: 4.0,
        color: ctx.theme.quote_bar,
    };
    for line in &mut out[before..] {
        line.left_bar = Some(bar);
    }
    h
}

/// Layout a code block with a full-width background and no wrapping.
fn layout_code_block(ctx: &mut Ctx, text: &str, area: Area, out: &mut Vec<Line>) -> f32 {
    let font_size = ctx.theme.base_font_size;
    let metrics = Metrics::new(font_size, ctx.theme.line_height_for(font_size));
    let attrs = Attrs::new()
        .family(Family::Monospace)
        .color(ctx.theme.code_text.to_cosmic());
    let mut buffer = Buffer::new_empty(metrics);
    {
        let fs = ctx.fonts.font_system_mut();
        buffer.set_wrap(fs, Wrap::None);
        buffer.set_size(fs, Some(area.width.max(1.0)), None);
        buffer.set_text(fs, text, &attrs, Shaping::Advanced, None);
    }
    let mut total = 0.0;
    for run in buffer.layout_runs() {
        let line_top = area.y + run.line_top;
        let mut glyphs = Vec::new();
        for glyph in run.glyphs {
            let phys = glyph.physical((area.x, run.line_y + area.y), 1.0);
            glyphs.push(Glyph {
                cache_key: phys.cache_key,
                x: phys.x,
                y: phys.y,
                color: ctx.theme.code_text,
                w: glyph.w,
                font_size: glyph.font_size,
                strike: false,
            });
        }
        push_line(
            out,
            Line {
                y: line_top,
                height: run.line_height,
                x: area.x,
                fragments: vec![Fragment {
                    text: run.text.to_owned(),
                    style: TextStyle {
                        code: true,
                        ..Default::default()
                    },
                    glyphs,
                }],
                background: Some(ctx.theme.code_bg),
                left_bar: None,
                rule: false,
                marker: None,
            },
            &ctx.y_range,
        );
        total += run.line_height;
    }
    total
}

/// Shape a sequence of styled runs (a paragraph/heading) into visual lines.
fn shape_runs(ctx: &mut Ctx, runs: &[Run], area: Area, spec: TextSpec, out: &mut Vec<Line>) -> f32 {
    let metrics = Metrics::new(spec.font_size, ctx.theme.line_height_for(spec.font_size));
    let mut spans = Vec::with_capacity(runs.len());
    for (i, run) in runs.iter().enumerate() {
        spans.push((
            run.text.clone(),
            attrs_for(run.style, spec.color, i + 1, ctx.theme),
        ));
    }
    let mut buffer = Buffer::new_empty(metrics);
    {
        let fs = ctx.fonts.font_system_mut();
        buffer.set_wrap(fs, Wrap::WordOrGlyph);
        buffer.set_size(fs, Some(area.width.max(1.0)), None);
        buffer.set_rich_text(
            fs,
            spans.iter().map(|(s, a)| (s.as_str(), a.clone())),
            &Attrs::new(),
            Shaping::Advanced,
            None,
        );
    }
    let mut total = 0.0;
    for run in buffer.layout_runs() {
        let line_top = area.y + run.line_top;
        let mut fragments: Vec<Fragment> = Vec::new();
        let mut current: Option<(usize, Vec<Glyph>)> = None;
        for glyph in run.glyphs {
            let run_id = glyph
                .metadata
                .saturating_sub(1)
                .min(runs.len().saturating_sub(1));
            let phys = glyph.physical((area.x, run.line_y + area.y), 1.0);
            let g = Glyph {
                cache_key: phys.cache_key,
                x: phys.x,
                y: phys.y,
                color: glyph.color_opt.map(from_cosmic).unwrap_or(spec.color),
                w: glyph.w,
                font_size: glyph.font_size,
                strike: runs[run_id].style.strike,
            };
            match &mut current {
                Some((id, glyphs)) if *id == run_id => glyphs.push(g),
                _ => {
                    if let Some((id, glyphs)) = current.take() {
                        fragments.push(Fragment {
                            text: runs[id].text.clone(),
                            style: runs[id].style,
                            glyphs,
                        });
                    }
                    current = Some((run_id, vec![g]));
                }
            }
        }
        if let Some((id, glyphs)) = current.take() {
            fragments.push(Fragment {
                text: runs[id].text.clone(),
                style: runs[id].style,
                glyphs,
            });
        }
        push_line(
            out,
            Line {
                y: line_top,
                height: run.line_height,
                x: area.x,
                fragments,
                background: None,
                left_bar: None,
                rule: false,
                marker: None,
            },
            &ctx.y_range,
        );
        total += run.line_height;
    }
    total
}

/// Shape plain (unstyled) multi-line text (raw HTML / tables).
fn shape_plain_text(
    ctx: &mut Ctx,
    text: &str,
    area: Area,
    spec: TextSpec,
    out: &mut Vec<Line>,
) -> f32 {
    let runs = vec![Run {
        text: text.to_owned(),
        style: TextStyle::default(),
    }];
    shape_runs(ctx, &runs, area, spec, out)
}

/// Shape a single-run marker and return its glyphs.
fn shape_marker(ctx: &mut Ctx, text: &str, x: f32, y: f32, spec: TextSpec) -> Vec<Glyph> {
    let mut lines = Vec::new();
    let runs = vec![Run {
        text: text.to_owned(),
        style: TextStyle::default(),
    }];
    shape_runs(
        ctx,
        &runs,
        Area {
            x,
            y,
            width: 1_000_000.0,
        },
        spec,
        &mut lines,
    );
    lines
        .into_iter()
        .flat_map(|l| l.fragments)
        .flat_map(|f| f.glyphs)
        .collect()
}

/// Layout a nested block sequence, virtualizing using estimates.
fn layout_blocks(ctx: &mut Ctx, blocks: &[Block], area: Area, out: &mut Vec<Line>) -> f32 {
    let overscan = overscan(ctx.theme);
    let mut cur_y = area.y;
    for block in blocks {
        let est = estimate_block_height(block, area.width, ctx.theme);
        if cur_y + est < ctx.y_range.start - overscan {
            cur_y += est;
            continue;
        }
        if cur_y > ctx.y_range.end + overscan {
            break;
        }
        cur_y += layout_block(
            ctx,
            block,
            Area {
                x: area.x,
                y: cur_y,
                width: area.width,
            },
            out,
        );
    }
    cur_y - area.y
}

/// Estimate a block's height without shaping.
fn estimate_block_height(block: &Block, width: f32, theme: &Theme) -> f32 {
    match &block.kind {
        BlockKind::Heading { level, inlines } => {
            let font_size = theme.heading_font_size(*level);
            estimate_lines(
                inline_text(inlines).chars().count(),
                width,
                font_size,
                theme,
            )
        }
        BlockKind::Paragraph { inlines } => estimate_lines(
            inline_text(inlines).chars().count(),
            width,
            theme.base_font_size,
            theme,
        ),
        BlockKind::List { items, .. } => {
            let item_width = (width - INDENT_STEP).max(1.0);
            items
                .iter()
                .flat_map(|i| &i.blocks)
                .map(|b| estimate_block_height(b, item_width, theme))
                .sum()
        }
        BlockKind::Quote { blocks } => {
            let inner_width = (width - INDENT_STEP).max(1.0);
            blocks
                .iter()
                .map(|b| estimate_block_height(b, inner_width, theme))
                .sum()
        }
        BlockKind::CodeBlock { text, .. } => {
            theme.line_height_for(theme.base_font_size) * text.lines().count().max(1) as f32
        }
        BlockKind::Rule => theme.line_height_for(theme.base_font_size),
        BlockKind::RawHtml { text } => {
            theme.line_height_for(theme.base_font_size) * text.lines().count().max(1) as f32
        }
        BlockKind::Table { rows, .. } => {
            theme.line_height_for(theme.base_font_size) * rows.len().max(1) as f32
        }
    }
}

fn estimate_lines(chars: usize, width: f32, font_size: f32, theme: &Theme) -> f32 {
    let chars_per_line = (width / (font_size * 0.6)).max(1.0);
    let lines = (chars as f32 / chars_per_line).ceil().max(1.0);
    lines * theme.line_height_for(font_size)
}

fn attrs_for(style: TextStyle, color: Color, metadata: usize, theme: &Theme) -> Attrs<'static> {
    let color = if style.link {
        theme.link
    } else if style.code {
        theme.code_text
    } else {
        color
    };
    let mut attrs = Attrs::new().color(color.to_cosmic()).metadata(metadata);
    if style.code {
        attrs = attrs.family(Family::Monospace);
    }
    if style.bold {
        attrs = attrs.weight(cosmic_text::Weight::BOLD);
    }
    if style.italic {
        attrs = attrs.style(cosmic_text::Style::Italic);
    }
    attrs
}

fn from_cosmic(c: cosmic_text::Color) -> Color {
    Color::rgba(c.r(), c.g(), c.b(), c.a())
}

fn push_line(out: &mut Vec<Line>, line: Line, y_range: &Range<f32>) {
    if line.y + line.height >= y_range.start && line.y <= y_range.end {
        out.push(line);
    }
}

fn marker_text(ordered: bool, number: u64, checked: Option<bool>) -> String {
    match checked {
        Some(true) => "[x]".to_owned(),
        Some(false) => "[ ]".to_owned(),
        None if ordered => format!("{number}."),
        None => "\u{2022}".to_owned(),
    }
}

/// Flatten nested inline elements into styled text runs.
fn flatten(inlines: &[Inline]) -> Vec<Run> {
    let mut out = Vec::new();
    let mut style = TextStyle::default();
    flatten_inlines(inlines, &mut out, &mut style);
    out
}

fn flatten_inlines(inlines: &[Inline], out: &mut Vec<Run>, style: &mut TextStyle) {
    for inline in inlines {
        match inline {
            Inline::Text(t) => push_run(out, t, *style),
            Inline::Code(t) => {
                let mut s = *style;
                s.code = true;
                push_run(out, t, s);
            }
            Inline::Strong(children) => {
                style.bold = true;
                flatten_inlines(children, out, style);
                style.bold = false;
            }
            Inline::Emphasis(children) => {
                style.italic = true;
                flatten_inlines(children, out, style);
                style.italic = false;
            }
            Inline::Strikethrough(children) => {
                style.strike = true;
                flatten_inlines(children, out, style);
                style.strike = false;
            }
            Inline::Link { children, .. } => {
                style.link = true;
                flatten_inlines(children, out, style);
                style.link = false;
            }
            Inline::Image { alt, .. } => push_run(out, alt, *style),
            Inline::SoftBreak => push_run(out, " ", *style),
            Inline::HardBreak => push_run(out, "\n", *style),
            Inline::RawHtml(t) => push_run(out, t, *style),
        }
    }
}

fn push_run(out: &mut Vec<Run>, text: &str, style: TextStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        if last.style == style {
            last.text.push_str(text);
            return;
        }
    }
    out.push(Run {
        text: text.to_owned(),
        style,
    });
}

/// Visible text of a nested inline sequence (used for estimates).
fn inline_text(inlines: &[Inline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        match inline {
            Inline::Text(t) | Inline::Code(t) | Inline::RawHtml(t) => out.push_str(t),
            Inline::Strong(c) | Inline::Emphasis(c) | Inline::Strikethrough(c) => {
                out.push_str(&inline_text(c));
            }
            Inline::Link { children, .. } => out.push_str(&inline_text(children)),
            Inline::Image { alt, .. } => out.push_str(alt),
            Inline::SoftBreak | Inline::HardBreak => out.push(' '),
        }
    }
    out
}
