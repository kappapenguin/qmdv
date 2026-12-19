//! Inline run flattening, text shaping, word wrapping, and source-span tagging.

use std::ops::Range;

use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, Wrap};
use qmdv_core::doc::{Align, Inline};
use qmdv_core::lines::char_cell_width;

use crate::theme::{Color, Theme};

use super::types::{Decoration, Fragment, Glyph, Line, Run, TextStyle};
use super::{Area, Ctx, TextSpec};

/// Offset a laid-out line's glyphs and decorations in document space.
pub(super) fn shift_line(line: &mut Line, dx: f32, dy: f32) {
    let dx = dx.round() as i32;
    let dy = dy.round() as i32;
    for fragment in &mut line.fragments {
        for glyph in &mut fragment.glyphs {
            glyph.x += dx;
            glyph.y += dy;
        }
    }
    for decoration in &mut line.decorations {
        decoration.x += dx as f32;
        decoration.y += dy as f32;
    }
    for placement in &mut line.maths {
        placement.x += dx as f32;
        placement.y += dy as f32;
    }
    if let Some(marker) = &mut line.marker {
        marker.x += dx as f32;
        for glyph in &mut marker.glyphs {
            glyph.x += dx;
            glyph.y += dy;
        }
    }
}

/// Shape runs and apply paragraph alignment (`<p align>`, `<center>`).
pub(super) fn shape_runs_aligned(
    ctx: &mut Ctx,
    runs: &[Run],
    area: Area,
    spec: TextSpec,
    align: Align,
    fixed_logical: Option<u32>,
    out: &mut Vec<Line>,
) -> f32 {
    let (mut lines, total) = shape_runs_all(ctx, runs, area, spec, fixed_logical);
    if align != Align::None {
        for line in &mut lines {
            if let Some((left, right)) = line_content_bounds(line) {
                let remaining = (area.width - (right - left)).max(0.0);
                let offset = match align {
                    Align::Center => remaining * 0.5,
                    Align::Right => remaining,
                    _ => 0.0,
                };
                let target = area.x + offset;
                shift_line_x(line, (target - left).round());
            }
        }
    }
    for line in lines {
        push_line(out, line, &ctx.y_range);
    }
    total
}

pub(super) fn truncate_text(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (count, ch) in text.chars().enumerate() {
        if count >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Horizontal extent of the glyphs on a shaped line (document coordinates).
pub(super) fn line_content_bounds(line: &Line) -> Option<(f32, f32)> {
    let mut left = f32::INFINITY;
    let mut right = f32::NEG_INFINITY;
    for fragment in &line.fragments {
        for glyph in &fragment.glyphs {
            left = left.min(glyph.x as f32);
            right = right.max(glyph.x as f32 + glyph.w.max(1.0));
        }
    }
    (left.is_finite() && right.is_finite()).then_some((left, right))
}

/// Translate a shaped line horizontally (glyphs and decorations).
pub(super) fn shift_line_x(line: &mut Line, dx: f32) {
    if dx == 0.0 {
        return;
    }
    let dx_int = dx.round() as i32;
    line.x += dx;
    for fragment in &mut line.fragments {
        for glyph in &mut fragment.glyphs {
            glyph.x += dx_int;
        }
    }
    for decoration in &mut line.decorations {
        decoration.x += dx;
    }
}

/// Measured width of styled runs without wrapping.
pub(super) fn measure_runs_width(ctx: &mut Ctx, runs: &[Run], font_size: f32) -> f32 {
    if runs.is_empty() {
        return 0.0;
    }
    let metrics = Metrics::new(font_size, ctx.theme.line_height_for(font_size));
    let mut buffer = Buffer::new_empty(metrics);
    {
        let fs = ctx.fonts.font_system_mut();
        buffer.set_wrap(fs, Wrap::None);
        buffer.set_size(fs, None, None);
        let spans: Vec<(String, Attrs<'static>)> = runs
            .iter()
            .enumerate()
            .map(|(i, run)| {
                (
                    run.text.clone(),
                    attrs_for(run.style, ctx.theme.text, i + 1, ctx.theme, font_size, 0),
                )
            })
            .collect();
        buffer.set_rich_text(
            fs,
            spans
                .iter()
                .map(|(text, attrs)| (text.as_str(), attrs.clone())),
            &Attrs::new(),
            Shaping::Advanced,
            None,
        );
    }
    buffer
        .layout_runs()
        .map(|run| run.line_w)
        .fold(0.0f32, f32::max)
}

/// Shape a sequence of styled runs (a paragraph/heading) into visual lines.
pub(super) fn shape_runs(
    ctx: &mut Ctx,
    runs: &[Run],
    area: Area,
    spec: TextSpec,
    out: &mut Vec<Line>,
) -> f32 {
    let (lines, total) = shape_runs_all(ctx, runs, area, spec, None);
    for line in lines {
        push_line(out, line, &ctx.y_range);
    }
    total
}

/// Shape runs whose first hard-break segment belongs to an existing logical
/// group (a paragraph split around inline math).
pub(super) fn shape_runs_with_logical(
    ctx: &mut Ctx,
    runs: &[Run],
    area: Area,
    spec: TextSpec,
    logical: u32,
    out: &mut Vec<Line>,
) -> f32 {
    let (lines, total) = shape_runs_all(ctx, runs, area, spec, Some(logical));
    for line in lines {
        push_line(out, line, &ctx.y_range);
    }
    total
}

/// Shape runs without the viewport filter (used by table cells, which are
/// placed afterwards) and return every produced line.
///
/// Explicit hard breaks (`  \n` / `<br>`, represented as `"\n"` runs) split the
/// input into separate logical groups so triple-click and copy keep the source
/// line break, while soft-wrapped rows of one paragraph share a group.
pub(super) fn shape_runs_all(
    ctx: &mut Ctx,
    runs: &[Run],
    area: Area,
    spec: TextSpec,
    fixed_logical: Option<u32>,
) -> (Vec<Line>, f32) {
    let metrics = Metrics::new(spec.font_size, ctx.theme.line_height_for(spec.font_size));
    let segments = hard_break_segments(runs);
    let segment_count = segments.len();
    let mut lines = Vec::new();
    let mut total = 0.0;
    let mut first_segment = true;
    let mut last_logical: Option<u32> = None;
    for (segment_index, segment) in segments.iter().enumerate() {
        if segment.is_empty() {
            // A break at the very start/end of this stretch is only a line
            // separator; the caller's Y already points at the next line. Only
            // an interior empty segment is a real blank line.
            if segment_index > 0 && segment_index + 1 < segment_count {
                total += metrics.line_height;
            }
            last_logical = None;
            first_segment = false;
            continue;
        }
        // A caller that owns one logical unit of source text (a paragraph
        // interrupted by inline math) pins the first segment to its id; later
        // hard-break segments are separate lines of the same block and get
        // fresh ids so triple-click keeps the explicit break.
        let logical = if first_segment {
            first_segment = false;
            fixed_logical.unwrap_or_else(|| ctx.take_logical())
        } else {
            ctx.take_logical()
        };
        let segment_area = Area {
            x: area.x,
            y: area.y + total,
            width: area.width,
        };
        let (mut segment_lines, segment_height) =
            shape_segment(ctx, segment, segment_area, spec, metrics, logical);
        lines.append(&mut segment_lines);
        total += segment_height;
        last_logical = Some(logical);
    }
    ctx.last_logical = last_logical;
    (lines, total)
}

/// Split styled runs at explicit hard breaks into logical segments.
pub(super) fn hard_break_segments(runs: &[Run]) -> Vec<Vec<Run>> {
    let mut segments: Vec<Vec<Run>> = vec![Vec::new()];
    for run in runs {
        let mut offset = 0usize;
        let mut pieces = run.text.split('\n').peekable();
        while let Some(piece) = pieces.next() {
            if !piece.is_empty() {
                let source_span = run
                    .source_span
                    .map(|(block_id, plain_start)| (block_id, plain_start + offset));
                segments.last_mut().expect("segment").push(Run {
                    text: piece.to_owned(),
                    style: run.style,
                    link: run.link.clone(),
                    source_span,
                });
            }
            offset += piece.len();
            if pieces.peek().is_some() {
                offset += 1;
                segments.push(Vec::new());
            }
        }
    }
    segments
}

/// Shape one hard-break-free segment into visual lines.
pub(super) fn shape_segment(
    ctx: &mut Ctx,
    runs: &[Run],
    area: Area,
    spec: TextSpec,
    metrics: Metrics,
    logical: u32,
) -> (Vec<Line>, f32) {
    let mut spans = Vec::with_capacity(runs.len());
    let mut run_starts = Vec::with_capacity(runs.len());
    let mut byte_cursor = 0usize;
    for (i, run) in runs.iter().enumerate() {
        run_starts.push(byte_cursor);
        byte_cursor += run.text.len();
        spans.push((
            run.text.clone(),
            attrs_for(
                run.style,
                spec.color,
                i + 1,
                ctx.theme,
                spec.font_size,
                spec.weight_delta,
            ),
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
    let mut lines = Vec::new();
    let mut total = 0.0;
    for run in buffer.layout_runs() {
        let line_top = area.y + run.line_top;
        // `LayoutRun::text` is the text of this visual line and glyph
        // start/end offsets are 0-based within it. Keep fragments line-local
        // so wrapped/multi-line runs never shift selection offsets.
        let line_text = run.text;
        let mut fragments: Vec<Fragment> = Vec::new();
        let mut current: Option<(usize, Vec<Glyph>)> = None;
        for glyph in run.glyphs {
            let run_id = glyph
                .metadata
                .saturating_sub(1)
                .min(runs.len().saturating_sub(1));
            let start = glyph.start.min(line_text.len());
            let end = glyph.end.max(glyph.start).min(line_text.len());
            let phys = glyph.physical((area.x, run.line_y + area.y), 1.0);
            let run_style = runs.get(run_id).map(|run| run.style).unwrap_or_default();
            let mut glyph_y = phys.y;
            if run_style.sup {
                glyph_y -= (spec.font_size * 0.32).round() as i32;
            } else if run_style.sub {
                glyph_y += (spec.font_size * 0.20).round() as i32;
            }
            let g = Glyph {
                cache_key: phys.cache_key,
                x: phys.x,
                x_offset: 0,
                y: glyph_y,
                color: glyph.color_opt.map(from_cosmic).unwrap_or(spec.color),
                w: glyph.w,
                font_size: glyph.font_size,
                strike: run_style.strike,
                byte: start,
                byte_end: end.max(start),
            };
            match &mut current {
                Some((id, glyphs)) if *id == run_id => glyphs.push(g),
                _ => {
                    if let Some((id, glyphs)) = current.take() {
                        let run_start = run_starts.get(id).copied().unwrap_or(0);
                        if let Some(fragment) =
                            line_fragment(runs, id, run_start, glyphs, line_text)
                        {
                            fragments.push(fragment);
                        }
                    }
                    current = Some((run_id, vec![g]));
                }
            }
        }
        if let Some((id, glyphs)) = current.take() {
            let run_start = run_starts.get(id).copied().unwrap_or(0);
            if let Some(fragment) = line_fragment(runs, id, run_start, glyphs, line_text) {
                fragments.push(fragment);
            }
        }
        let decorations =
            inline_code_decorations(&fragments, run.line_height, spec.font_size, ctx.theme);
        // `run.text` is the original (unwrapped) line text and glyph offsets
        // index into it, so the bytes after the last glyph of this visual line
        // are exactly the whitespace consumed by the soft wrap (if any).
        let line_end = run
            .glyphs
            .iter()
            .map(|glyph| glyph.end.min(line_text.len()))
            .max()
            .unwrap_or(0);
        let soft_break = run
            .text
            .get(line_end..)
            .and_then(|rest| rest.chars().next())
            .is_some_and(char::is_whitespace);
        lines.push(Line {
            y: line_top,
            height: run.line_height,
            x: area.x,
            block: ctx.block,
            fragments,
            background: None,
            left_bars: Vec::new(),
            rule: false,
            marker: None,
            decorations,
            details: None,
            image: None,
            maths: Vec::new(),
            source_row: None,
            logical,
            soft_break,
            x_range: None,
            h_region: None,
            code_copy: None,
        });
        total += run.line_height;
    }
    (lines, total)
}

/// Rounded backgrounds behind inline `` `code` `` fragments on one line.
pub(super) fn inline_code_decorations(
    fragments: &[Fragment],
    line_height: f32,
    font_size: f32,
    theme: &Theme,
) -> Vec<Decoration> {
    let mut decorations = Vec::new();
    let pad = (font_size * 0.12).max(1.0);
    for fragment in fragments {
        if (!fragment.style.code && !fragment.style.kbd) || fragment.glyphs.is_empty() {
            continue;
        }
        let left = fragment
            .glyphs
            .iter()
            .map(|glyph| glyph.x as f32)
            .fold(f32::INFINITY, f32::min);
        let right = fragment
            .glyphs
            .iter()
            .map(|glyph| glyph.x as f32 + glyph.w.max(1.0))
            .fold(f32::NEG_INFINITY, f32::max);
        if !left.is_finite() || !right.is_finite() || right <= left {
            continue;
        }
        let height = (font_size * 1.35).min(line_height).max(1.0);
        let y = (line_height - height) * 0.5;
        // Font sizes are physical pixels: allow the radius to grow on high DPI
        // instead of capping it at the 1× value.
        let radius = (font_size * 0.18).clamp(2.0, 24.0);
        if fragment.style.kbd {
            // Keycap: a 1px border ring behind a slightly lighter fill.
            decorations.push(Decoration::rounded(
                left - pad - 1.0,
                y - 1.0,
                (right - left) + pad * 2.0 + 2.0,
                height + 2.0,
                radius + 1.0,
                theme.kbd_border,
            ));
            decorations.push(Decoration::rounded(
                left - pad,
                y,
                (right - left) + pad * 2.0,
                height,
                radius,
                theme.kbd_bg,
            ));
        } else {
            decorations.push(Decoration::rounded(
                left - pad,
                y,
                (right - left) + pad * 2.0,
                height,
                radius,
                theme.inline_code_bg,
            ));
        }
    }
    decorations
}

/// Build a line-local fragment for one run, rebasing glyph offsets so they are
/// relative to [`Fragment::text`].
pub(super) fn line_fragment(
    runs: &[Run],
    id: usize,
    run_start: usize,
    mut glyphs: Vec<Glyph>,
    line_text: &str,
) -> Option<Fragment> {
    let first = glyphs.iter().map(|g| g.byte).min()?;
    let last = glyphs
        .iter()
        .map(|g| g.byte_end)
        .max()
        .unwrap_or(first)
        .max(first);
    let first = floor_boundary(line_text, first);
    let last = floor_boundary(line_text, last).max(first);
    for glyph in &mut glyphs {
        glyph.byte = glyph.byte.clamp(first, last) - first;
        glyph.byte_end = glyph.byte_end.clamp(first, last) - first;
    }
    let style = runs.get(id).map(|r| r.style).unwrap_or_default();
    let link = runs.get(id).and_then(|r| r.link.clone());
    let source_span = runs.get(id).and_then(|r| {
        let (block_id, plain_start) = r.source_span?;
        let local_start = first.saturating_sub(run_start);
        let local_end = last.saturating_sub(run_start).max(local_start);
        Some((
            block_id,
            (plain_start + local_start)..(plain_start + local_end),
        ))
    });
    Some(Fragment {
        text: line_text[first..last].to_owned(),
        byte_range: 0..(last - first),
        style,
        link,
        glyphs,
        source_span,
    })
}

pub(super) fn floor_boundary(text: &str, mut byte: usize) -> usize {
    byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// Shape plain (unstyled) multi-line text (raw HTML / tables).
pub(super) fn shape_plain_text(
    ctx: &mut Ctx,
    text: &str,
    area: Area,
    spec: TextSpec,
    out: &mut Vec<Line>,
) -> f32 {
    let runs = vec![Run {
        text: text.to_owned(),
        style: TextStyle::default(),
        link: None,
        source_span: None,
    }];
    shape_runs(ctx, &runs, area, spec, out)
}

/// Shape a single-run marker and return its glyphs.
pub(super) fn shape_marker(
    ctx: &mut Ctx,
    text: &str,
    x: f32,
    y: f32,
    spec: TextSpec,
) -> Vec<Glyph> {
    let mut lines = Vec::new();
    let runs = vec![Run {
        text: text.to_owned(),
        style: TextStyle::default(),
        link: None,
        source_span: None,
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

pub(super) fn attrs_for(
    style: TextStyle,
    color: Color,
    metadata: usize,
    theme: &Theme,
    font_size: f32,
    weight_delta: i16,
) -> Attrs<'static> {
    let color = if style.link {
        theme.link
    } else if style.kbd {
        theme.kbd_text
    } else if style.code {
        theme.inline_code_fg
    } else {
        color
    };
    let base_weight = i32::from(theme.font_weight) + i32::from(weight_delta);
    let weight = if style.bold {
        base_weight + i32::from(qmdv_core::settings::BOLD_WEIGHT_DELTA)
    } else {
        base_weight
    }
    .clamp(100, 900) as u16;
    let mut attrs = Attrs::new()
        .color(color.to_cosmic())
        .metadata(metadata)
        .weight(cosmic_text::Weight(weight));
    if style.code || style.kbd {
        attrs = attrs.family(Family::Monospace);
    }
    if style.italic {
        attrs = attrs.style(cosmic_text::Style::Italic);
    }
    if style.sup || style.sub {
        attrs = attrs.metrics(Metrics::new(
            (font_size * 0.72).max(1.0),
            theme.line_height_for(font_size),
        ));
    }
    attrs
}

pub(super) fn from_cosmic(c: cosmic_text::Color) -> Color {
    Color::rgba(c.r(), c.g(), c.b(), c.a())
}

pub(super) fn push_line(out: &mut Vec<Line>, line: Line, y_range: &Range<f32>) {
    if line.y + line.height >= y_range.start && line.y <= y_range.end {
        out.push(line);
    }
}

pub(super) fn marker_text(ordered: bool, number: u64, checked: Option<bool>) -> String {
    match checked {
        Some(true) => "\u{2611}".to_owned(),  // ☑
        Some(false) => "\u{2610}".to_owned(), // ☐
        None if ordered => format!("{number}."),
        None => "\u{2022}".to_owned(),
    }
}

/// Plain-text byte length contributed by `inline` to `SourceSpanMap`.
pub(super) fn inline_plain_len(inline: &Inline) -> usize {
    match inline {
        Inline::Text(t) | Inline::Code(t) | Inline::RawHtml(t) => t.len(),
        Inline::Image(img) => img.alt.len(),
        Inline::Math(math) => math.tex.len(),
        Inline::SoftBreak | Inline::HardBreak => 1,
        Inline::FootnoteReference(_) => 0,
        Inline::Strong(children)
        | Inline::Emphasis(children)
        | Inline::Strikethrough(children)
        | Inline::Kbd(children)
        | Inline::Superscript(children)
        | Inline::Subscript(children) => children.iter().map(inline_plain_len).sum(),
        Inline::Link(link) => link.children.iter().map(inline_plain_len).sum(),
    }
}

/// Flatten nested inline elements into styled text runs without source mapping.
pub(super) fn flatten(inlines: &[Inline], hard_breaks: bool) -> Vec<Run> {
    let mut cursor = 0usize;
    flatten_with_source(inlines, hard_breaks, None, &mut cursor)
}

/// Flatten nested inline elements into styled text runs, recording each run's
/// `(block_id, plain_offset)` for Markdown source copy when `source_block` is `Some`.
pub(super) fn flatten_with_source(
    inlines: &[Inline],
    hard_breaks: bool,
    source_block: Option<usize>,
    plain_cursor: &mut usize,
) -> Vec<Run> {
    let mut out = Vec::new();
    let mut style = TextStyle::default();
    let mut link: Option<String> = None;
    flatten_inlines(
        inlines,
        &mut out,
        &mut style,
        &mut link,
        hard_breaks,
        source_block,
        plain_cursor,
    );
    out
}

pub(super) fn flatten_inlines(
    inlines: &[Inline],
    out: &mut Vec<Run>,
    style: &mut TextStyle,
    link: &mut Option<String>,
    hard_breaks: bool,
    source_block: Option<usize>,
    plain_cursor: &mut usize,
) {
    for inline in inlines {
        match inline {
            Inline::Text(t) => {
                let span = source_block.map(|id| (id, *plain_cursor));
                *plain_cursor += t.len();
                push_run(out, t, *style, link.clone(), span);
            }
            Inline::Code(t) => {
                let mut s = *style;
                s.code = true;
                let span = source_block.map(|id| (id, *plain_cursor));
                *plain_cursor += t.len();
                push_run(out, t, s, link.clone(), span);
            }
            Inline::Strong(children) => {
                let previous = style.bold;
                style.bold = true;
                flatten_inlines(
                    children,
                    out,
                    style,
                    link,
                    hard_breaks,
                    source_block,
                    plain_cursor,
                );
                style.bold = previous;
            }
            Inline::Emphasis(children) => {
                let previous = style.italic;
                style.italic = true;
                flatten_inlines(
                    children,
                    out,
                    style,
                    link,
                    hard_breaks,
                    source_block,
                    plain_cursor,
                );
                style.italic = previous;
            }
            Inline::Strikethrough(children) => {
                let previous = style.strike;
                style.strike = true;
                flatten_inlines(
                    children,
                    out,
                    style,
                    link,
                    hard_breaks,
                    source_block,
                    plain_cursor,
                );
                style.strike = previous;
            }
            Inline::Kbd(children) => {
                let previous = style.kbd;
                style.kbd = true;
                flatten_inlines(
                    children,
                    out,
                    style,
                    link,
                    hard_breaks,
                    source_block,
                    plain_cursor,
                );
                style.kbd = previous;
            }
            Inline::Superscript(children) => {
                let previous = style.sup;
                let previous_sub = style.sub;
                style.sup = true;
                style.sub = false;
                flatten_inlines(
                    children,
                    out,
                    style,
                    link,
                    hard_breaks,
                    source_block,
                    plain_cursor,
                );
                style.sup = previous;
                style.sub = previous_sub;
            }
            Inline::Subscript(children) => {
                let previous = style.sub;
                let previous_sup = style.sup;
                style.sub = true;
                style.sup = false;
                flatten_inlines(
                    children,
                    out,
                    style,
                    link,
                    hard_breaks,
                    source_block,
                    plain_cursor,
                );
                style.sub = previous;
                style.sup = previous_sup;
            }
            Inline::Link(link_inline) => {
                let previous = style.link;
                let previous_url = link.replace(link_inline.url.to_string());
                style.link = true;
                flatten_inlines(
                    &link_inline.children,
                    out,
                    style,
                    link,
                    hard_breaks,
                    source_block,
                    plain_cursor,
                );
                style.link = previous;
                *link = previous_url;
            }
            Inline::Image(image) => {
                let span = source_block.map(|id| (id, *plain_cursor));
                *plain_cursor += image.alt.len();
                push_run(out, &image.alt, *style, link.clone(), span);
            }
            Inline::Math(math) => {
                let span = source_block.map(|id| (id, *plain_cursor));
                *plain_cursor += math.tex.len();
                push_run(out, &math.tex, *style, link.clone(), span);
            }
            Inline::SoftBreak => {
                let text = if hard_breaks { "\n" } else { " " };
                let span = source_block.map(|id| (id, *plain_cursor));
                *plain_cursor += 1;
                push_run(out, text, *style, link.clone(), span);
            }
            Inline::HardBreak => {
                let span = source_block.map(|id| (id, *plain_cursor));
                *plain_cursor += 1;
                push_run(out, "\n", *style, link.clone(), span);
            }
            Inline::FootnoteReference(reference) => {
                let number = reference.number;
                let mut s = *style;
                s.link = true;
                let text = superscript_number(number);
                push_run(out, &text, s, Some(format!("#fn-{number}")), None);
            }
            Inline::RawHtml(t) => {
                let span = source_block.map(|id| (id, *plain_cursor));
                *plain_cursor += t.len();
                push_run(out, t, *style, link.clone(), span);
            }
        }
    }
}

/// Unicode superscript digits for footnote reference markers.
pub(super) fn superscript_number(number: usize) -> String {
    let mut out = String::new();
    for ch in number.to_string().chars() {
        let sup = match ch {
            '0' => '\u{2070}',
            '1' => '\u{00b9}',
            '2' => '\u{00b2}',
            '3' => '\u{00b3}',
            '4' => '\u{2074}',
            '5' => '\u{2075}',
            '6' => '\u{2076}',
            '7' => '\u{2077}',
            '8' => '\u{2078}',
            '9' => '\u{2079}',
            other => other,
        };
        out.push(sup);
    }
    out
}

pub(super) fn push_run(
    out: &mut Vec<Run>,
    text: &str,
    style: TextStyle,
    link: Option<String>,
    source_span: Option<(usize, usize)>,
) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        let contiguous_source = match (last.source_span, source_span) {
            (Some((lb, lp)), Some((rb, rp))) => lb == rb && lp + last.text.len() == rp,
            (None, None) => true,
            _ => false,
        };
        if last.style == style && last.link == link && contiguous_source {
            last.text.push_str(text);
            return;
        }
    }
    out.push(Run {
        text: text.to_owned(),
        style,
        link,
        source_span,
    });
}

/// Widest visual-line width of nested inline content without allocating:
/// hard breaks always split lines, soft breaks split only when `hard_breaks`.
/// ASCII counts as one column, everything else as two.
pub(super) fn inline_units(inlines: &[Inline], hard_breaks: bool) -> usize {
    inline_unit_segments(inlines, hard_breaks)
        .into_iter()
        .max()
        .unwrap_or(0)
}

/// Split inline content into per-source-line unit counts. Hard breaks always
/// start a new segment; soft breaks do too only when `hard_breaks` is set.
pub(super) fn inline_unit_segments(inlines: &[Inline], hard_breaks: bool) -> Vec<usize> {
    inline_unit_segments_filtered(inlines, hard_breaks, false)
}

pub(super) fn inline_unit_segments_filtered(
    inlines: &[Inline],
    hard_breaks: bool,
    skip_media: bool,
) -> Vec<usize> {
    let mut segments = vec![0usize];
    collect_inline_units(inlines, hard_breaks, skip_media, &mut segments);
    segments
}

pub(super) fn collect_inline_units(
    inlines: &[Inline],
    hard_breaks: bool,
    skip_media: bool,
    segments: &mut Vec<usize>,
) {
    for inline in inlines {
        match inline {
            Inline::Text(t) | Inline::Code(t) | Inline::RawHtml(t) => {
                *segments.last_mut().expect("segment") += text_units(t);
            }
            Inline::Strong(c)
            | Inline::Emphasis(c)
            | Inline::Strikethrough(c)
            | Inline::Kbd(c)
            | Inline::Superscript(c)
            | Inline::Subscript(c) => collect_inline_units(c, hard_breaks, skip_media, segments),
            Inline::Link(link) => {
                collect_inline_units(&link.children, hard_breaks, skip_media, segments)
            }
            Inline::Image(image) => {
                if !skip_media {
                    *segments.last_mut().expect("segment") += text_units(&image.alt);
                }
            }
            Inline::Math(math) => {
                if !(skip_media && math.display) {
                    *segments.last_mut().expect("segment") += text_units(&math.tex);
                }
            }
            Inline::FootnoteReference(reference) => {
                *segments.last_mut().expect("segment") +=
                    reference.number.to_string().chars().count();
            }
            Inline::SoftBreak => {
                if hard_breaks {
                    segments.push(0);
                } else {
                    *segments.last_mut().expect("segment") += 1;
                }
            }
            Inline::HardBreak => segments.push(0),
        }
    }
}

pub(super) fn text_units(text: &str) -> usize {
    text.chars().map(char_cell_width).sum()
}
