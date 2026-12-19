//! Block element height estimation and layout (paragraphs, headings, lists,
//! quotes/alerts, code blocks, images, math, Mermaid, `<details>`, rules).

use std::sync::Arc;

use qmdv_core::doc::{AlertKind, Align, Block, BlockKind, ImageInline, Inline};
use qmdv_core::lines::LineSource;

use crate::code::{CodeRowSpec, column_window, shape_code_row, visible_row_window};
use crate::image_cache::DecodedImage;
use crate::math::{self, MathRequest};
use crate::media::{ImageRequest, ImageSource, MediaContext, remote_decode_size, resolve_source};
use crate::mermaid::{self, MermaidRequest};
use crate::theme::{Color, Theme};

use super::inline::{
    flatten, flatten_with_source, inline_plain_len, inline_unit_segments_filtered, marker_text,
    push_line, push_run, shape_marker, shape_plain_text, shape_runs, shape_runs_aligned,
    shape_runs_all, shape_runs_with_logical, shift_line, truncate_text,
};
use super::table::{estimate_table_height, layout_table};
use super::types::{
    CodeBlockMetric, CodeBlockMetricKey, CodeCopy, Decoration, HScrollRegion, ImagePlacement,
    ImageState, LeftBar, Line, Marker, MathPlacement, Run, TaskCheckbox, TextStyle,
};
use super::{
    Area, Ctx, DEFAULT_IMAGE_HEIGHT, DEFAULT_IMAGE_WIDTH, H_SCROLL_PAD, IMAGE_PAD,
    MAX_IMAGE_HEIGHT, REMOTE_PLACEHOLDER_HEIGHT, REMOTE_PLACEHOLDER_WIDTH, TextSpec, indent_step,
    overscan,
};

/// Layout a single block, pushing visible lines into `out` and returning the
/// block's real total height (including the inter-block gap).
pub(super) fn layout_block(ctx: &mut Ctx, block: &Block, area: Area, out: &mut Vec<Line>) -> f32 {
    let content = match &block.kind {
        BlockKind::Heading { level, inlines, .. } => {
            let font_size = ctx.theme.heading_font_size(*level);
            let mut plain_cursor = 0usize;
            shape_runs(
                ctx,
                &flatten_with_source(inlines, ctx.hard_breaks, Some(block.id), &mut plain_cursor),
                area,
                TextSpec::heading(font_size, ctx.theme.heading),
                out,
            )
        }
        BlockKind::Paragraph { inlines, align } => layout_paragraph(
            ctx,
            block.id,
            inlines,
            *align,
            area,
            TextSpec::new(ctx.theme.base_font_size, ctx.theme.text),
            out,
        ),
        BlockKind::List {
            ordered,
            start,
            items,
        } => layout_list(ctx, *ordered, *start, items, area, out),
        BlockKind::Quote { kind, blocks } => layout_quote(ctx, *kind, blocks, area, out),
        BlockKind::Details {
            summary,
            blocks,
            open,
        } => layout_details(ctx, block.id, summary, blocks, *open, area, out),
        BlockKind::CodeBlock {
            text,
            lang,
            filename,
        } => layout_code_block(ctx, block.id, text, lang, filename.as_deref(), area, out),
        BlockKind::MathBlock { tex } => layout_display_math(ctx, tex, Align::Center, area, out),
        BlockKind::Mermaid { source } => layout_mermaid(ctx, block.id, source, area, out),
        BlockKind::Rule => {
            let height = ctx.theme.line_height_for(ctx.theme.base_font_size);
            push_line(
                out,
                Line {
                    y: area.y,
                    height,
                    x: area.x,
                    block: ctx.block,
                    fragments: Vec::new(),
                    background: None,
                    left_bars: Vec::new(),
                    rule: true,
                    marker: None,
                    decorations: Vec::new(),
                    details: None,
                    image: None,
                    maths: Vec::new(),
                    source_row: None,
                    logical: 0,
                    soft_break: false,
                    x_range: None,
                    h_region: None,
                    code_copy: None,
                },
                &ctx.y_range,
            );
            height
        }
        BlockKind::RawHtml { text } => shape_plain_text(
            ctx,
            text,
            area,
            TextSpec::new(ctx.theme.base_font_size, ctx.theme.text),
            out,
        ),
        BlockKind::Table {
            alignments,
            header,
            rows,
        } => layout_table(ctx, block.id, alignments, header, rows, area, out),
    };
    content + ctx.theme.block_gap
}

/// Layout a paragraph, splitting block-level images and formulas out of the
/// text flow. Inline formulas are appended to the preceding text line (baseline
/// aligned) when they fit; display formulas get their own centred line.
pub(super) fn layout_paragraph(
    ctx: &mut Ctx,
    block_id: usize,
    inlines: &[Inline],
    align: Align,
    area: Area,
    spec: TextSpec,
    out: &mut Vec<Line>,
) -> f32 {
    let mut y = area.y;
    let mut plain_cursor = 0usize;
    // Track the logical group that continues across inline formulas. A hard
    // break ends it (`ctx.last_logical == None`), so the next piece starts a
    // fresh group instead of reusing an id from the previous source line.
    let mut current_logical: Option<u32> = None;
    let mut start = 0usize;
    let mut index = 0usize;
    while index < inlines.len() {
        // README badges are `[![alt](image)](link)`: an image nested inside a
        // link (or another inline container). Emit it through the same image
        // pipeline instead of flattening it to alt text.
        let nested = collect_nested_images(&inlines[index]);
        if !nested.is_empty() {
            if index > start {
                y += flush_paragraph_slice(
                    ctx,
                    block_id,
                    &inlines[start..index],
                    area,
                    y,
                    spec,
                    align,
                    &mut plain_cursor,
                    &mut current_logical,
                    out,
                );
            }
            for image in nested {
                y += layout_image(
                    ctx,
                    &image.url,
                    &image.alt,
                    image.width,
                    image.height,
                    align,
                    Area {
                        x: area.x,
                        y,
                        width: area.width,
                    },
                    out,
                );
            }
            plain_cursor += inline_plain_len(&inlines[index]);
            current_logical = None;
            start = index + 1;
            index += 1;
            continue;
        }
        match &inlines[index] {
            Inline::Image(image) => {
                if index > start {
                    y += flush_paragraph_slice(
                        ctx,
                        block_id,
                        &inlines[start..index],
                        area,
                        y,
                        spec,
                        align,
                        &mut plain_cursor,
                        &mut current_logical,
                        out,
                    );
                }
                y += layout_image(
                    ctx,
                    &image.url,
                    &image.alt,
                    image.width,
                    image.height,
                    align,
                    Area {
                        x: area.x,
                        y,
                        width: area.width,
                    },
                    out,
                );
                // The image is its own logical unit; text on either side must
                // not be joined into one triple-click/copy group.
                plain_cursor += image.alt.len();
                current_logical = None;
                start = index + 1;
                index += 1;
            }
            Inline::Math(math) if math.display => {
                if index > start {
                    y += flush_paragraph_slice(
                        ctx,
                        block_id,
                        &inlines[start..index],
                        area,
                        y,
                        spec,
                        align,
                        &mut plain_cursor,
                        &mut current_logical,
                        out,
                    );
                }
                y += layout_display_math(
                    ctx,
                    &math.tex,
                    align,
                    Area {
                        x: area.x,
                        y,
                        width: area.width,
                    },
                    out,
                );
                // A display formula is a block of its own; the following text
                // is a new logical group.
                plain_cursor += math.tex.len();
                current_logical = None;
                start = index + 1;
                index += 1;
            }
            Inline::Math(math) => {
                if index > start {
                    y += flush_paragraph_slice(
                        ctx,
                        block_id,
                        &inlines[start..index],
                        area,
                        y,
                        spec,
                        align,
                        &mut plain_cursor,
                        &mut current_logical,
                        out,
                    );
                }
                let hard_breaks = ctx.hard_breaks;
                let next = inlines[index + 1..]
                    .iter()
                    .position(|inline| {
                        matches!(
                            inline,
                            Inline::Image(_) | Inline::Math(_) | Inline::HardBreak
                        ) || (hard_breaks && matches!(inline, Inline::SoftBreak))
                    })
                    .map(|offset| index + 1 + offset)
                    .unwrap_or(inlines.len());
                let logical = match current_logical {
                    Some(id) => id,
                    None => ctx.take_logical(),
                };
                let (advance, consumed) = layout_inline_math(
                    ctx,
                    &math.tex,
                    &inlines[index + 1..next],
                    Area {
                        x: area.x,
                        y,
                        width: area.width,
                    },
                    spec,
                    // Attach only when the preceding content stayed on the
                    // same logical line. A hard break clears `current_logical`
                    // so the formula starts on the next line instead of being
                    // glued to the line before the break.
                    current_logical.is_some(),
                    logical,
                    out,
                );
                y += advance;
                // An attached tail always shares this formula's logical group.
                // A tail that could not be attached (a hard break or a wide
                // formula) is reprocessed by the outer loop, which assigns the
                // next group id itself.
                plain_cursor += math.tex.len();
                for skipped in &inlines[index + 1..index + 1 + consumed] {
                    plain_cursor += inline_plain_len(skipped);
                }
                current_logical = Some(logical);
                start = index + 1 + consumed;
                index = start;
            }
            _ => index += 1,
        }
    }
    if start < inlines.len() {
        y += flush_paragraph_slice(
            ctx,
            block_id,
            &inlines[start..],
            area,
            y,
            spec,
            align,
            &mut plain_cursor,
            &mut current_logical,
            out,
        );
    }
    y - area.y
}

fn collect_nested_images(inline: &Inline) -> Vec<&ImageInline> {
    let mut nested = Vec::new();
    match inline {
        Inline::Link(link) => collect_images(&link.children, &mut nested),
        Inline::Strong(children)
        | Inline::Emphasis(children)
        | Inline::Strikethrough(children)
        | Inline::Kbd(children)
        | Inline::Superscript(children)
        | Inline::Subscript(children) => collect_images(children, &mut nested),
        _ => {}
    }
    nested
}

#[allow(clippy::too_many_arguments)]
fn flush_paragraph_slice(
    ctx: &mut Ctx,
    block_id: usize,
    slice: &[Inline],
    area: Area,
    y: f32,
    spec: TextSpec,
    align: Align,
    plain_cursor: &mut usize,
    current_logical: &mut Option<u32>,
    out: &mut Vec<Line>,
) -> f32 {
    let runs = flatten_with_source(slice, ctx.hard_breaks, Some(block_id), plain_cursor);
    shape_paragraph_text(ctx, &runs, area, y, spec, align, current_logical, out)
}

/// Shape one stretch of paragraph text, carrying the logical group id across
/// the inline formulas that split the paragraph.
#[allow(clippy::too_many_arguments)]
pub(super) fn shape_paragraph_text(
    ctx: &mut Ctx,
    runs: &[Run],
    area: Area,
    y: f32,
    spec: TextSpec,
    align: Align,
    current_logical: &mut Option<u32>,
    out: &mut Vec<Line>,
) -> f32 {
    let advance = shape_runs_aligned(
        ctx,
        runs,
        Area {
            x: area.x,
            y,
            width: area.width,
        },
        spec,
        align,
        *current_logical,
        out,
    );
    // `shape_runs_all` records whether the stretch ended at a hard break.
    *current_logical = ctx.last_logical;
    advance
}

/// Build an empty visual line carrying only a formula placement.
pub(super) fn math_line(
    ctx: &Ctx,
    x: f32,
    y: f32,
    height: f32,
    placement: MathPlacement,
    logical: u32,
) -> Line {
    Line {
        y,
        height,
        x,
        block: ctx.block,
        fragments: Vec::new(),
        background: None,
        left_bars: Vec::new(),
        rule: false,
        marker: None,
        decorations: Vec::new(),
        details: None,
        image: None,
        maths: vec![placement],
        source_row: None,
        logical,
        soft_break: false,
        x_range: None,
        h_region: None,
        code_copy: None,
    }
}

/// Layout a display formula as a centred, standalone line.
pub(super) fn layout_display_math(
    ctx: &mut Ctx,
    tex: &str,
    align: Align,
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let base = ctx.theme.base_font_size;
    let (raster_w, raster_h, image) = match math::measure_math(ctx.fonts, tex, true, base) {
        Ok(measured) => {
            let (rw, rh) = (measured.raster_width, measured.raster_height);
            match web_math_image(ctx, tex, true, base, rw, rh, area.width, ctx.theme.text) {
                Some(image) => (rw, rh, image),
                None => match math::render_math(
                    ctx.fonts,
                    ctx.media.as_ref().map(|media| &media.images),
                    tex,
                    true,
                    ctx.theme.dark,
                    base,
                    ctx.theme.text,
                ) {
                    Ok(rendered) => (
                        rendered.raster_width().round().max(1.0) as u32,
                        rendered.raster_height().round().max(1.0) as u32,
                        rendered.image,
                    ),
                    Err(_) => return math_text_fallback(ctx, tex, area, out, base),
                },
            }
        }
        Err(_) => {
            // M-2: the Pure Rust parser cannot handle this TeX. While the
            // WebView is available, still ask KaTeX for a raster using a
            // text-width estimate; only fall back to raw TeX when KaTeX is
            // unavailable or has already failed for this key.
            let (rw, rh) = estimate_math_raster(tex, base, area.width, true);
            match web_math_image(ctx, tex, true, base, rw, rh, area.width, ctx.theme.text) {
                Some(image) => (rw, rh, image),
                None => return math_text_fallback(ctx, tex, area, out, base),
            }
        }
    };
    let width = raster_w as f32;
    let height = raster_h as f32;
    let remaining = (area.width - width).max(0.0);
    let offset = match align {
        Align::Right => remaining,
        Align::Left => 0.0,
        _ => remaining * 0.5,
    };
    let line = math_line(
        ctx,
        area.x,
        area.y,
        height,
        MathPlacement {
            x: area.x + offset,
            y: 0.0,
            w: width,
            h: height,
            image: Some(image),
            tex: tex.to_owned(),
            display: true,
        },
        0,
    );
    push_line(out, line, &ctx.y_range);
    height
}

/// Raw-TeX fallback shown when neither engine can render a formula.
pub(super) fn math_text_fallback(
    ctx: &mut Ctx,
    tex: &str,
    area: Area,
    out: &mut Vec<Line>,
    base: f32,
) -> f32 {
    let runs = vec![Run {
        text: format!("${tex}$"),
        style: TextStyle {
            code: true,
            ..TextStyle::default()
        },
        link: None,
        source_span: None,
    }];
    shape_runs(ctx, &runs, area, TextSpec::new(base, ctx.theme.text), out)
}

/// Rough reserved box for a formula the Pure Rust parser rejects. The exact
/// value only needs to be stable per `(tex, font size, width)` so the KaTeX
/// cache key and the layout box agree across frames.
pub(super) fn estimate_math_raster(
    tex: &str,
    base: f32,
    area_width: f32,
    display: bool,
) -> (u32, u32) {
    let count = tex.chars().count().min(4096) as f32;
    let per_char = if display { 0.62 } else { 0.56 };
    let max_width = if area_width.is_finite() {
        area_width.max(base * 4.0).min(4096.0)
    } else {
        (base * 40.0).min(4096.0)
    };
    let width = (count * base * per_char)
        .clamp(base * 2.0, max_width)
        .ceil()
        .max(1.0);
    let height = (base * if display { 2.4 } else { 1.8 })
        .ceil()
        .clamp(1.0, 4096.0);
    (width as u32, height as u32)
}

/// Prefer the raster produced by the bundled KaTeX engine inside the shared
/// WebView, queueing a render request when it is not cached yet.
///
/// Returns the cached KaTeX raster when the LRU already holds it. In that case
/// the caller must *not* rasterize the Pure Rust fallback (the 10 MB LRU would
/// otherwise hold both copies and evict itself). `None` means "no WebView
/// raster yet": use the Pure Rust render, unless the request was not even
/// queued (web unavailable / previously failed) — the caller still falls back
/// safely.
#[allow(clippy::too_many_arguments)]
pub(super) fn web_math_image(
    ctx: &mut Ctx,
    tex: &str,
    display: bool,
    font_px: f32,
    reserved_w: u32,
    reserved_h: u32,
    max_width: f32,
    color: Color,
) -> Option<Arc<DecodedImage>> {
    let shared = ctx.media.as_ref().map(|media| &media.images)?;
    if shared.web_unavailable() {
        return None;
    }
    let key = math::web_math_key(
        tex,
        display,
        font_px,
        reserved_w,
        reserved_h,
        ctx.theme.dark,
    );
    if let Some(image) = shared.cached_math(&key) {
        return Some(image);
    }
    if shared.math_web_failed(&key) {
        return None;
    }
    let max_width = if max_width.is_finite() {
        max_width.max(1.0)
    } else {
        1.0
    };
    let font_px = if font_px.is_finite() {
        font_px.clamp(1.0, 512.0)
    } else {
        1.0
    };
    ctx.math_requests.push(MathRequest {
        key,
        tex: tex.to_owned(),
        display,
        font_px,
        max_width,
        width: reserved_w,
        height: reserved_h,
        color,
        dark: ctx.theme.dark,
    });
    None
}

/// Layout a Mermaid diagram as a centred, standalone block.
///
/// Parsing/layout and the Pure Rust fallback raster are synchronous (cheap and
/// deterministic), so the block height is final on the first frame. A request
/// for the bundled mermaid.js engine (OS WebView → SVG) is queued as well; when
/// that SVG raster lands in the shared LRU under [`mermaid::svg_mermaid_key`]
/// the next frame uses it, keeping the reserved box exactly.
pub(super) fn layout_mermaid(
    ctx: &mut Ctx,
    block_id: usize,
    source: &str,
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let base = ctx.theme.base_font_size;
    let shared = ctx.media.as_ref().map(|media| &media.images);
    let mut image = None;
    let (width, height) = match mermaid::measure_mermaid(ctx.fonts, source, base, area.width) {
        Ok(measured) => {
            let raster_width = measured.raster_width;
            let raster_height = measured.raster_height;
            let key = mermaid::svg_mermaid_key(source, raster_width, raster_height, ctx.theme.dark);
            if let Some(cached) = shared.and_then(|images| images.cached_mermaid(&key)) {
                // C-5: the mermaid.js raster wins; skip the Pure Rust raster
                // (and its LRU insertion) entirely.
                image = Some(cached);
            } else {
                match mermaid::render_mermaid(
                    ctx.fonts, shared, source, ctx.theme, base, area.width,
                ) {
                    Ok(rendered) => {
                        image = Some(rendered.image);
                        if let Some(images) = shared {
                            if !images.web_unavailable() && !images.mermaid_web_failed(&key) {
                                ctx.mermaid_requests.push(MermaidRequest {
                                    key,
                                    source: source.to_owned(),
                                    width: raster_width,
                                    height: raster_height,
                                    dark: ctx.theme.dark,
                                });
                            }
                        }
                    }
                    Err(reason) => {
                        return mermaid_code_fallback(ctx, block_id, source, area, out, &reason);
                    }
                }
            }
            (raster_width as f32, raster_height as f32)
        }
        Err(reason) => {
            // M-2: the Pure Rust engine does not understand this diagram
            // (`gitGraph`, `mindmap`, …). While the WebView is available, ask
            // mermaid.js for it using a default reserved box instead of falling
            // back to a code block immediately.
            let default_width = area.width.clamp(160.0, 640.0).ceil().max(1.0);
            let default_height = 260.0f32;
            let raster_width = default_width as u32;
            let raster_height = default_height as u32;
            let key = mermaid::svg_mermaid_key(source, raster_width, raster_height, ctx.theme.dark);
            let Some(images) = shared else {
                return mermaid_code_fallback(ctx, block_id, source, area, out, &reason);
            };
            if let Some(cached) = images.cached_mermaid(&key) {
                image = Some(cached);
            } else if images.web_unavailable() || images.mermaid_web_failed(&key) {
                return mermaid_code_fallback(ctx, block_id, source, area, out, &reason);
            } else {
                ctx.mermaid_requests.push(MermaidRequest {
                    key,
                    source: source.to_owned(),
                    width: raster_width,
                    height: raster_height,
                    dark: ctx.theme.dark,
                });
            }
            (default_width, default_height)
        }
    };

    let offset = ((area.width - width) * 0.5).max(0.0);
    let line = Line {
        y: area.y,
        height,
        x: area.x,
        block: ctx.block,
        fragments: Vec::new(),
        background: None,
        left_bars: Vec::new(),
        rule: false,
        marker: None,
        decorations: Vec::new(),
        details: None,
        image: Some(ImagePlacement {
            x: area.x + offset,
            y: 0.0,
            w: width,
            h: height,
            image,
            alt: String::new(),
            state: ImageState::Ready,
            animated_key: None,
        }),
        maths: Vec::new(),
        source_row: None,
        logical: ctx.take_logical(),
        soft_break: false,
        x_range: None,
        h_region: None,
        code_copy: None,
    };
    push_line(out, line, &ctx.y_range);
    height
}

/// Highlighted `mermaid` code block + one reason line, used when neither engine
/// can draw a diagram.
pub(super) fn mermaid_code_fallback(
    ctx: &mut Ctx,
    block_id: usize,
    source: &str,
    area: Area,
    out: &mut Vec<Line>,
    reason: &str,
) -> f32 {
    let base = ctx.theme.base_font_size;
    let height = layout_code_block(ctx, block_id, source, "mermaid", None, area, out);
    let runs = vec![Run {
        text: format!("Mermaid: {reason}"),
        style: TextStyle::default(),
        link: None,
        source_span: None,
    }];
    let error_height = shape_runs(
        ctx,
        &runs,
        Area {
            x: area.x,
            y: area.y + height,
            width: area.width,
        },
        TextSpec::new((base * 0.9).max(8.0), ctx.theme.alert_caution),
        out,
    );
    height + error_height
}

/// Place an inline formula. Returns how much extra vertical space was used
/// beyond the already-laid text.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_inline_math(
    ctx: &mut Ctx,
    tex: &str,
    tail: &[Inline],
    area: Area,
    spec: TextSpec,
    allow_attach: bool,
    logical: u32,
    out: &mut Vec<Line>,
) -> (f32, usize) {
    let pad = math::MATH_PAD;
    let (raster_w, raster_h, above, below, image) =
        match math::measure_math(ctx.fonts, tex, false, spec.font_size) {
            Ok(measured) => {
                let (rw, rh) = (measured.raster_width, measured.raster_height);
                match web_math_image(
                    ctx,
                    tex,
                    false,
                    spec.font_size,
                    rw,
                    rh,
                    area.width,
                    spec.color,
                ) {
                    Some(image) => (rw, rh, measured.height, measured.depth, image),
                    None => match math::render_math(
                        ctx.fonts,
                        ctx.media.as_ref().map(|media| &media.images),
                        tex,
                        false,
                        ctx.theme.dark,
                        spec.font_size,
                        spec.color,
                    ) {
                        Ok(rendered) => (
                            rendered.raster_width().round().max(1.0) as u32,
                            rendered.raster_height().round().max(1.0) as u32,
                            rendered.height,
                            rendered.depth,
                            rendered.image,
                        ),
                        Err(_) => {
                            let runs = vec![Run {
                                text: format!("${tex}$"),
                                style: TextStyle {
                                    code: true,
                                    ..TextStyle::default()
                                },
                                link: None,
                                source_span: None,
                            }];
                            return (
                                shape_runs_with_logical(ctx, &runs, area, spec, logical, out),
                                0,
                            );
                        }
                    },
                }
            }
            Err(_) => {
                // M-2: unsupported by the Pure Rust parser; try KaTeX with an
                // estimated box and only show raw TeX if that fails too.
                let (rw, rh) = estimate_math_raster(tex, spec.font_size, area.width, false);
                match web_math_image(
                    ctx,
                    tex,
                    false,
                    spec.font_size,
                    rw,
                    rh,
                    area.width,
                    spec.color,
                ) {
                    Some(image) => (rw, rh, spec.font_size * 0.8, spec.font_size * 0.3, image),
                    None => {
                        let runs = vec![Run {
                            text: format!("${tex}$"),
                            style: TextStyle {
                                code: true,
                                ..TextStyle::default()
                            },
                            link: None,
                            source_span: None,
                        }];
                        return (
                            shape_runs_with_logical(ctx, &runs, area, spec, logical, out),
                            0,
                        );
                    }
                }
            }
        };
    let width = raster_w as f32;
    let height = raster_h as f32;
    let gap = spec.font_size * 0.25;

    let mut placed = false;
    let mut line_index = 0usize;
    let mut baseline = area.y;
    let mut right = area.x;
    let mut bottom = area.y;

    if allow_attach {
        if let Some(index) = out.len().checked_sub(1) {
            let line = &out[index];
            if line.block == ctx.block
                && line.image.is_none()
                && (line.y + line.height - area.y).abs() < 1.0
            {
                let glyph_right = line
                    .fragments
                    .iter()
                    .flat_map(|fragment| fragment.glyphs.iter())
                    .map(|glyph| glyph.x as f32 + glyph.w)
                    .fold(line.x, f32::max);
                // M-7: consecutive formulas (`$a$$b$`) must not overlap; the
                // right edge has to include any formula already on the line.
                let math_right = line
                    .maths
                    .iter()
                    .map(|placement| placement.x + placement.w)
                    .fold(line.x, f32::max);
                let line_right = glyph_right.max(math_right);
                let line_baseline = line.y + line.height * 0.78;
                if line_right + gap + width <= area.x + area.width {
                    let math_x = line_right + gap;
                    let top = line_baseline - above - pad;
                    // M-7: a tall formula must grow the line downwards, not
                    // move its top into the previous line. Shift the existing
                    // content down so the formula's top starts at `line.y`.
                    let shift = (line.y - top).max(0.0);
                    let effective_baseline = line_baseline + shift;
                    let old_bottom = line.y + line.height + shift;
                    let new_bottom = old_bottom
                        .max(effective_baseline + below + pad)
                        .max(top + shift + height);
                    let line = &mut out[index];
                    if shift > 0.0 {
                        shift_line(line, 0.0, shift);
                    }
                    line.height = new_bottom - line.y;
                    line.maths.push(MathPlacement {
                        x: math_x,
                        y: top + shift - line.y,
                        w: width,
                        h: height,
                        image: Some(image.clone()),
                        tex: tex.to_owned(),
                        display: false,
                    });
                    placed = true;
                    line_index = index;
                    baseline = effective_baseline;
                    right = math_x + width;
                    bottom = new_bottom;
                }
            }
        }
    }

    if !placed {
        let before = out.len();
        let line = math_line(
            ctx,
            area.x,
            area.y,
            height,
            MathPlacement {
                x: area.x,
                y: 0.0,
                w: width,
                h: height,
                image: Some(image),
                tex: tex.to_owned(),
                display: false,
            },
            logical,
        );
        push_line(out, line, &ctx.y_range);
        if out.len() > before {
            placed = true;
            line_index = out.len() - 1;
        }
        baseline = area.y + pad + above;
        right = area.x + width;
        bottom = area.y + height;
    }

    // Continue the following text on the same line when it fits. This keeps
    // prose such as "日本語 $x$ 日本語" on one line instead of forcing every
    // post-formula run onto a new line.
    let mut consumed = 0usize;
    if placed && !tail.is_empty() {
        let remaining = area.x + area.width - (right + gap);
        if remaining > spec.font_size * 4.0 {
            let runs = flatten(tail, ctx.hard_breaks);
            if !runs.is_empty() {
                let (mut lines, _) = shape_runs_all(
                    ctx,
                    &runs,
                    Area {
                        x: area.x,
                        y: out[line_index].y,
                        width: remaining,
                    },
                    spec,
                    Some(logical),
                );
                if lines.len() == 1 && !runs.iter().any(|run| run.text.contains('\n')) {
                    if let Some(mut tail_line) = lines.pop() {
                        let tail_baseline = tail_line.y + tail_line.height * 0.78;
                        shift_line(
                            &mut tail_line,
                            right + gap - area.x,
                            baseline - tail_baseline,
                        );
                        let line = &mut out[line_index];
                        let old_bottom = line.y + line.height;
                        line.fragments.extend(tail_line.fragments);
                        line.decorations.extend(tail_line.decorations);
                        let new_top = line.y.min(tail_line.y);
                        let new_bottom = old_bottom.max(tail_line.y + tail_line.height);
                        line.y = new_top;
                        line.height = new_bottom - new_top;
                        bottom = new_bottom;
                        consumed = tail.len();
                    }
                }
            }
        }
    }

    ((bottom - area.y).max(0.0), consumed)
}

/// Layout a `<details>` disclosure block.
pub(super) fn layout_details(
    ctx: &mut Ctx,
    block_id: usize,
    summary: &[Inline],
    blocks: &[Block],
    open: bool,
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let marker_text = if open { "\u{25be} " } else { "\u{25b8} " };
    let marker_len = marker_text.len();
    let mut runs = vec![Run {
        text: marker_text.to_owned(),
        style: TextStyle::default(),
        link: None,
        source_span: None,
    }];
    runs.extend(flatten(summary, ctx.hard_breaks));
    let (mut lines, summary_height) = shape_runs_all(
        ctx,
        &runs,
        area,
        TextSpec::new(ctx.theme.base_font_size, ctx.theme.text),
        None,
    );
    let marker_color = ctx.theme.details_marker;
    // Only the leading marker glyphs of the first line carry the marker color:
    // the summary text itself must keep the normal text color even when it
    // starts with the same text on later wrapped lines.
    if let Some(line) = lines.first_mut() {
        line.details = Some(block_id);
        if let Some(fragment) = line.fragments.first_mut() {
            for glyph in &mut fragment.glyphs {
                if glyph.byte < marker_len {
                    glyph.color = marker_color;
                }
            }
        }
    }
    for line in lines.iter_mut().skip(1) {
        line.details = Some(block_id);
    }
    for line in lines {
        push_line(out, line, &ctx.y_range);
    }
    if !open {
        return summary_height;
    }
    let inner_width = (area.width - indent_step(ctx.theme)).max(1.0);
    let inner = layout_blocks(
        ctx,
        blocks,
        Area {
            x: area.x + indent_step(ctx.theme),
            y: area.y + summary_height,
            width: inner_width,
        },
        out,
    );
    summary_height + inner
}

/// Resolved layout information for one image.
pub(super) struct ImageMetrics {
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) state: ImageState,
    pub(super) image: Option<Arc<DecodedImage>>,
    pub(super) request: Option<ImageRequest>,
    pub(super) animated_key: Option<crate::image_cache::ImageKey>,
}

/// Resolve an image source to its final display size and cached pixels.
///
/// Header probing is synchronous (cheap); pixel decoding is requested through
/// the shared cache and performed on a worker thread by the app.
pub(super) fn image_metrics(
    media: Option<&MediaContext>,
    url: &str,
    width_attr: Option<u32>,
    height_attr: Option<u32>,
    content_width: f32,
    request: bool,
) -> ImageMetrics {
    let content_width = content_width.max(1.0);
    let placeholder = |state: ImageState| ImageMetrics {
        width: content_width.clamp(1.0, DEFAULT_IMAGE_WIDTH),
        height: DEFAULT_IMAGE_HEIGHT,
        state,
        image: None,
        request: None,
        animated_key: None,
    };
    let Some(media) = media else {
        return placeholder(ImageState::Unsupported);
    };
    let source = resolve_source(url, &media.base_dir);
    // Remote images have two extra canonical sizes: the placeholder shown
    // before the fetch finishes, and the bounded decode size used for the
    // shared LRU key (display size may differ, the blitter scales).
    let (natural, remote_decode): ((f32, f32), Option<(u32, u32)>) = match &source {
        ImageSource::Local(_) => match media.images.probe(&source) {
            Ok((width, height)) => ((width as f32, height as f32), None),
            Err(_) => {
                let mut metrics = placeholder(ImageState::Error);
                metrics.width = content_width.clamp(1.0, DEFAULT_IMAGE_WIDTH);
                metrics.height = DEFAULT_IMAGE_HEIGHT;
                return metrics;
            }
        },
        ImageSource::Remote(url) => {
            if !media.load_remote_images {
                return ImageMetrics {
                    width: content_width.clamp(1.0, REMOTE_PLACEHOLDER_WIDTH),
                    height: REMOTE_PLACEHOLDER_HEIGHT,
                    state: ImageState::Remote,
                    image: None,
                    request: None,
                    animated_key: None,
                };
            }
            if let Some((natural_w, natural_h)) = media.images.remote_dimensions(url) {
                (
                    (natural_w as f32, natural_h as f32),
                    Some(remote_decode_size((natural_w, natural_h))),
                )
            } else {
                let width = width_attr
                    .map(|value| value as f32)
                    .unwrap_or(REMOTE_PLACEHOLDER_WIDTH)
                    .clamp(1.0, content_width);
                let height = height_attr
                    .map(|value| value as f32)
                    .unwrap_or(REMOTE_PLACEHOLDER_HEIGHT)
                    .clamp(1.0, MAX_IMAGE_HEIGHT);
                let width = width.round().clamp(1.0, 100_000.0) as u32;
                let height = height.round().clamp(1.0, 100_000.0) as u32;
                let key = match media.images.key_for(&source, width, height) {
                    Ok(key) => key,
                    Err(_) => {
                        return ImageMetrics {
                            width: width as f32,
                            height: height as f32,
                            state: ImageState::Error,
                            image: None,
                            request: None,
                            animated_key: None,
                        };
                    }
                };
                if let Some(image) = media.images.cached(&key) {
                    let animated_key = image.is_animated().then_some(key);
                    return ImageMetrics {
                        width: width as f32,
                        height: height as f32,
                        state: ImageState::Ready,
                        image: Some(image),
                        request: None,
                        animated_key,
                    };
                }
                if media.images.failure(&key).is_some() {
                    return ImageMetrics {
                        width: width as f32,
                        height: height as f32,
                        state: ImageState::Error,
                        image: None,
                        request: None,
                        animated_key: None,
                    };
                }
                let request = request
                    .then(|| media.images.request_decode(&source, width, height))
                    .flatten();
                return ImageMetrics {
                    width: width as f32,
                    height: height as f32,
                    state: ImageState::Loading,
                    image: None,
                    request,
                    animated_key: None,
                };
            }
        }
        ImageSource::Data(_) => return placeholder(ImageState::Unsupported),
        ImageSource::Invalid => return placeholder(ImageState::Error),
    };
    if !(natural.0 > 0.0 && natural.1 > 0.0) {
        return placeholder(ImageState::Error);
    }

    let (mut width, mut height) = match (width_attr, height_attr) {
        (Some(width), Some(height)) => (width as f32, height as f32),
        (Some(width), None) => {
            let width = width as f32;
            (width, width * natural.1 / natural.0.max(1.0))
        }
        (None, Some(height)) => {
            let height = height as f32;
            (height * natural.0 / natural.1.max(1.0), height)
        }
        (None, None) => (natural.0, natural.1),
    };
    if width > content_width {
        let scale = content_width / width.max(1.0);
        width *= scale;
        height *= scale;
    }
    if height > MAX_IMAGE_HEIGHT {
        let scale = MAX_IMAGE_HEIGHT / height.max(1.0);
        width *= scale;
        height *= scale;
    }
    // Keep a single image comfortably inside the shared 10 MB budget
    // (~2.5 megapixels of RGBA data).
    const MAX_DISPLAY_PIXELS: f32 = 2_500_000.0;
    if width * height > MAX_DISPLAY_PIXELS {
        let scale = (MAX_DISPLAY_PIXELS / (width * height)).sqrt();
        width *= scale;
        height *= scale;
    }
    let width = width.round().clamp(1.0, 100_000.0);
    let height = height.round().clamp(1.0, 100_000.0);
    let (key_width, key_height) = match (&source, remote_decode) {
        (ImageSource::Remote(_), Some((decode_width, decode_height))) => {
            (decode_width, decode_height)
        }
        _ => (width as u32, height as u32),
    };
    let key = match media.images.key_for(&source, key_width, key_height) {
        Ok(key) => key,
        Err(_) => {
            return ImageMetrics {
                width,
                height,
                state: ImageState::Error,
                image: None,
                request: None,
                animated_key: None,
            };
        }
    };
    if let Some(image) = media.images.cached(&key) {
        let animated_key = image.is_animated().then_some(key);
        return ImageMetrics {
            width,
            height,
            state: ImageState::Ready,
            image: Some(image),
            request: None,
            animated_key,
        };
    }
    if media.images.failure(&key).is_some() {
        return ImageMetrics {
            width,
            height,
            state: ImageState::Error,
            image: None,
            request: None,
            animated_key: None,
        };
    }
    let request = request
        .then(|| media.images.request_decode(&source, key_width, key_height))
        .flatten();
    ImageMetrics {
        width,
        height,
        state: ImageState::Loading,
        image: None,
        request,
        animated_key: None,
    }
}

/// Reserve one visual line for a block-level image (placeholder or pixels).
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_image(
    ctx: &mut Ctx,
    url: &str,
    alt: &str,
    width_attr: Option<u32>,
    height_attr: Option<u32>,
    align: Align,
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let metrics = image_metrics(ctx.media, url, width_attr, height_attr, area.width, true);
    if let Some(request) = metrics.request {
        ctx.image_requests.push(request);
    }
    // Honour `<p align>` / `<center>` for block images as well.
    let offset = match align {
        Align::Center => ((area.width - metrics.width) * 0.5).max(0.0),
        Align::Right => (area.width - metrics.width).max(0.0),
        _ => 0.0,
    };
    let image_x = area.x + offset;
    let line_height = metrics.height + IMAGE_PAD * 2.0;
    let mut fragments = Vec::new();
    if metrics.image.is_none() {
        let caption = image_caption(metrics.state, alt);
        if !caption.is_empty() {
            let runs = vec![Run {
                text: caption,
                style: TextStyle::default(),
                link: None,
                source_span: None,
            }];
            let (mut lines, _) = shape_runs_all(
                ctx,
                &runs,
                Area {
                    x: image_x + IMAGE_PAD,
                    y: area.y + IMAGE_PAD,
                    width: (metrics.width - IMAGE_PAD * 2.0).max(1.0),
                },
                TextSpec::new(ctx.theme.base_font_size * 0.9, ctx.theme.image_text),
                None,
            );
            if let Some(line) = lines.first_mut() {
                fragments = std::mem::take(&mut line.fragments);
            }
        }
    }
    let border = ctx.theme.image_border;
    let decorations = vec![
        Decoration::fill(image_x, 0.0, metrics.width, line_height, ctx.theme.image_bg),
        Decoration::fill(image_x, 0.0, metrics.width, 1.0, border),
        Decoration::fill(image_x, line_height - 1.0, metrics.width, 1.0, border),
        Decoration::fill(image_x, 0.0, 1.0, line_height, border),
        Decoration::fill(image_x + metrics.width - 1.0, 0.0, 1.0, line_height, border),
    ];
    let placement = ImagePlacement {
        x: image_x,
        y: IMAGE_PAD,
        w: metrics.width,
        h: metrics.height,
        image: metrics.image,
        alt: alt.to_owned(),
        state: metrics.state,
        animated_key: metrics.animated_key,
    };
    push_line(
        out,
        Line {
            y: area.y,
            height: line_height,
            x: image_x,
            block: ctx.block,
            fragments,
            background: None,
            left_bars: Vec::new(),
            rule: false,
            marker: None,
            decorations,
            details: None,
            image: Some(placement),
            maths: Vec::new(),
            source_row: None,
            logical: ctx.take_logical(),
            soft_break: false,
            x_range: None,
            h_region: None,
            code_copy: None,
        },
        &ctx.y_range,
    );
    line_height
}

pub(super) fn image_caption(state: ImageState, alt: &str) -> String {
    let alt = truncate_text(alt, 200);
    let suffix = match state {
        ImageState::Loading => {
            return if alt.is_empty() {
                "画像を読み込み中…".to_owned()
            } else {
                alt
            };
        }
        ImageState::Ready => return alt,
        ImageState::Error => "画像を読み込めません",
        ImageState::Remote => "リモート画像は無効",
        ImageState::Unsupported => "この画像形式は未対応",
    };
    if alt.is_empty() {
        suffix.to_owned()
    } else {
        format!("{alt}（{suffix}）")
    }
}

/// Layout a list, virtualizing across items using height estimates.
pub(super) fn layout_list(
    ctx: &mut Ctx,
    ordered: bool,
    start: u64,
    items: &[qmdv_core::doc::ListItem],
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let indent = indent_step(ctx.theme);
    let item_x = area.x + indent;
    let item_width = (area.width - indent).max(1.0);
    let overscan = overscan(ctx.theme);
    let mut cur_y = area.y;
    let mut number = start;
    for item in items {
        let known: f32 = item.blocks.iter().map(|b| ctx.cache.height(b.id)).sum();
        // Never `break`: remaining items still contribute their height.
        if cur_y + known < ctx.y_range.start - overscan || cur_y > ctx.y_range.end + overscan {
            cur_y += known;
            number += 1;
            continue;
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
        // Attach the marker only when the item's *first* visual line was
        // emitted (it may be scrolled above the viewport while later lines
        // are still visible).
        let marker_text = marker_text(ordered, number, item.checked);
        let first_is_item_start = out
            .get(before)
            .is_some_and(|line| (line.y - cur_y).abs() < 0.5);
        if first_is_item_start {
            let marker_color = match item.checked {
                Some(true) => ctx.theme.task_checked,
                Some(false) => ctx.theme.task_unchecked,
                None => ctx.theme.marker,
            };
            let task = item.checked.and_then(|checked| {
                item.task_offset.map(|byte_offset| TaskCheckbox {
                    byte_offset,
                    checked,
                })
            });
            let marker = Marker {
                text: marker_text.clone(),
                x: area.x,
                glyphs: shape_marker(
                    ctx,
                    &marker_text,
                    area.x,
                    cur_y,
                    TextSpec::new(ctx.theme.base_font_size, marker_color),
                ),
                task,
            };
            if let Some(first) = out.get_mut(before) {
                first.marker = Some(marker);
            }
        }
        cur_y += h;
        number += 1;
    }
    cur_y - area.y
}

/// Layout a block quote / GitHub alert, virtualizing across inner blocks.
pub(super) fn layout_quote(
    ctx: &mut Ctx,
    kind: AlertKind,
    blocks: &[Block],
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let alert = kind.is_alert();
    let inner_x = area.x + indent_step(ctx.theme);
    let inner_width = (area.width - indent_step(ctx.theme)).max(1.0);
    let before = out.len();
    let mut content_y = area.y;

    if alert {
        let color = ctx.theme.alert_color(kind);
        let mut runs = Vec::new();
        push_run(
            &mut runs,
            alert_icon(kind),
            TextStyle {
                bold: true,
                ..TextStyle::default()
            },
            None,
            None,
        );
        push_run(&mut runs, "  ", TextStyle::default(), None, None);
        push_run(
            &mut runs,
            kind.label(),
            TextStyle {
                bold: true,
                ..TextStyle::default()
            },
            None,
            None,
        );
        let font_size = ctx.theme.base_font_size;
        content_y += shape_runs(
            ctx,
            &runs,
            Area {
                x: inner_x,
                y: content_y,
                width: inner_width,
            },
            TextSpec::new(font_size, color),
            out,
        );
    }

    let h = layout_blocks(
        ctx,
        blocks,
        Area {
            x: inner_x,
            y: content_y,
            width: inner_width,
        },
        out,
    );

    let bar = LeftBar {
        x: if alert {
            area.x.max(0.0)
        } else {
            (area.x + 8.0).max(0.0)
        },
        thickness: 4.0,
        color: ctx.theme.alert_color(kind),
    };
    // Muted quote text: recolor normal prose/headings/markers, but keep the
    // distinct link and inline-code colors readable inside quotes. Alerts use
    // the normal text color and only tint the background.
    let quote_text = ctx.theme.quote_text;
    let body = [ctx.theme.text, ctx.theme.heading, ctx.theme.marker];
    let alert_bg = alert.then(|| ctx.theme.alert_bg(kind));
    for line in &mut out[before..] {
        line.left_bars.push(bar);
        if let Some(bg) = alert_bg {
            line.decorations.insert(
                0,
                Decoration::fill(area.x, 0.0, area.width, line.height, bg),
            );
        }
        if alert {
            continue;
        }
        for fragment in &mut line.fragments {
            for glyph in &mut fragment.glyphs {
                if body.contains(&glyph.color) {
                    glyph.color = quote_text;
                }
            }
        }
        if let Some(marker) = &mut line.marker {
            for glyph in &mut marker.glyphs {
                if body.contains(&glyph.color) {
                    glyph.color = quote_text;
                }
            }
        }
    }
    content_y - area.y + h
}

pub(super) fn alert_icon(kind: AlertKind) -> &'static str {
    match kind {
        AlertKind::Plain | AlertKind::Note => "\u{24d8}", // ⓘ
        AlertKind::Tip => "\u{2605}",                     // ★
        AlertKind::Important => "\u{2757}",               // ❗
        AlertKind::Warning => "\u{26a0}",                 // ⚠
        AlertKind::Caution => "\u{2716}",                 // ✖
    }
}

/// Layout a code block with a full-width background, a header row and no
/// wrapping.
///
/// The header shows the optional file name / language on the left and a
/// copy-icon button on the right. Only rows (and the header) intersecting the
/// viewport (plus one row of overscan) are shaped; the total height is the
/// header plus the line count times the fixed line height. When the
/// highlighter is loaded (it is prepared on a background thread), token colors
/// come from [`CodeBlockStyles`]; until then rows are drawn in the plain code
/// color.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_code_block(
    ctx: &mut Ctx,
    block_id: usize,
    text: &str,
    lang: &str,
    filename: Option<&str>,
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    if ctx.wrap {
        layout_code_block_wrapped(ctx, block_id, text, lang, filename, area, out)
    } else {
        let font_size = ctx.theme.base_font_size;
        let measured = ctx.fonts.mono_cell_width(font_size);
        let cell_w = if measured.is_finite() && measured > 0.0 {
            measured
        } else {
            font_size * 0.6
        };
        layout_code_block_unwrapped(ctx, block_id, text, lang, filename, area, out, cell_w)
    }
}

/// Wrapped Markdown code block: lines break by cell width so nothing clips
/// off-screen. The visual row count drives the block height.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_code_block_wrapped(
    ctx: &mut Ctx,
    block_id: usize,
    text: &str,
    lang: &str,
    filename: Option<&str>,
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let font_size = ctx.theme.base_font_size;
    let line_height = ctx.theme.line_height_for(font_size);
    let header_height = line_height;
    let code_top = area.y + header_height;
    let cell_w = {
        let measured = ctx.fonts.mono_cell_width(font_size);
        if measured.is_finite() && measured > 0.0 {
            measured
        } else {
            font_size * 0.6
        }
    };
    let max_cells = ((area.width.max(1.0) / cell_w).floor() as usize).max(1);
    let line_count = code_line_count(text);
    let y_start = ctx.y_range.start;
    let y_end = ctx.y_range.end;
    let header_visible =
        area.y + header_height >= y_start - line_height && area.y <= y_end + line_height;
    let tab_width = ctx.tab_width;
    let (source, job) =
        ctx.code_styles
            .highlight_for(block_id, text, lang, ctx.theme.dark, tab_width);
    // Count wrapped rows from the same tab-expanded display lines that are
    // shaped below, caching the per-line cumulative rows so scrolling/hovering
    // does not rescan large blocks every frame.
    let key = CodeBlockMetricKey {
        block_id,
        width_bits: area.width.to_bits(),
        wrap: true,
        tab_width,
        font_size_bits: font_size.to_bits(),
        cell_w_bits: cell_w.to_bits(),
    };
    let (total_rows, visible_rows) = {
        let metric = ctx.cache.code_block_metrics(key, || {
            let mut cumulative = Vec::with_capacity(line_count + 1);
            cumulative.push(0usize);
            let mut total = 0usize;
            for row in 0..line_count {
                let display = source
                    .display_line(row, tab_width)
                    .unwrap_or(std::borrow::Cow::Borrowed(""));
                let rows = crate::code::wrapped_row_count(&display, max_cells);
                total = total.saturating_add(rows);
                cumulative.push(total);
            }
            CodeBlockMetric::Wrapped {
                total_rows: total.max(1),
                cumulative,
            }
        });
        match metric {
            CodeBlockMetric::Wrapped {
                total_rows,
                cumulative,
            } => {
                let total_rows = *total_rows;
                let visible_top = y_start - line_height;
                let visible_bottom = y_end + line_height;
                let mut first_hi = line_count;
                let mut first_lo = 0usize;
                while first_lo < first_hi {
                    let mid = (first_lo + first_hi) / 2;
                    let bottom = code_top + cumulative[mid + 1] as f32 * line_height;
                    if bottom < visible_top {
                        first_lo = mid + 1;
                    } else {
                        first_hi = mid;
                    }
                }
                let first = first_lo;
                let mut last_lo = first;
                let mut last_hi = line_count;
                while last_lo < last_hi {
                    let mid = (last_lo + last_hi) / 2;
                    let top = code_top + cumulative[mid] as f32 * line_height;
                    if top <= visible_bottom {
                        last_lo = mid + 1;
                    } else {
                        last_hi = mid;
                    }
                }
                let last = last_lo;
                let mut visible = Vec::with_capacity(last.saturating_sub(first));
                for row in first..last {
                    let start = cumulative[row];
                    let rows = cumulative[row + 1].saturating_sub(start).max(1);
                    let top = code_top + start as f32 * line_height;
                    let bottom = top + rows as f32 * line_height;
                    if bottom >= visible_top && top <= visible_bottom {
                        visible.push(VisibleCodeRow { row, top });
                    }
                }
                (total_rows, visible)
            }
            _ => unreachable!("wrapped code metric key"),
        }
    };
    let total = header_height + line_height * total_rows as f32;
    if y_end + line_height < code_top || y_start - line_height > area.y + total {
        return total;
    }
    if header_visible {
        push_code_block_header(ctx, block_id, lang, filename, area, out);
    }
    for visible in visible_rows {
        let row = visible.row;
        let display = source
            .display_line(row, tab_width)
            .unwrap_or(std::borrow::Cow::Borrowed(""));
        let spans = job
            .as_ref()
            .map(|job| job.spans_for_range(&source, row, row + 1))
            .and_then(|mut rows| rows.pop())
            .unwrap_or_default();
        let row_window = visible_row_window(
            visible.top,
            line_height,
            y_start - line_height,
            y_end + line_height,
        );
        let before = out.len();
        shape_code_row(
            ctx.fonts,
            CodeRowSpec {
                text: &display,
                spans: &spans,
                x: area.x,
                top: visible.top,
                width: area.width.max(1.0),
                font_size,
                font_weight: ctx.theme.font_weight,
                line_height,
                wrap: true,
                default_color: ctx.theme.code_text,
                block: ctx.block,
                h_region: None,
                row: Some(row),
                background: Some(ctx.theme.code_bg),
                row_window: Some(row_window),
                col_window: None,
            },
            out,
        );
        tag_code_block_source(&source, block_id, row, &mut out[before..]);
    }
    total
}

/// One logical line whose visual rows intersect the viewport.
pub(super) struct VisibleCodeRow {
    pub(super) row: usize,
    pub(super) top: f32,
}

/// Unwrapped Markdown code block: rows keep their full cell width and the
/// block registers an [`HScrollRegion`] when it is wider than the viewport.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_code_block_unwrapped(
    ctx: &mut Ctx,
    block_id: usize,
    text: &str,
    lang: &str,
    filename: Option<&str>,
    area: Area,
    out: &mut Vec<Line>,
    cell_w: f32,
) -> f32 {
    let font_size = ctx.theme.base_font_size;
    let line_height = ctx.theme.line_height_for(font_size);
    let header_height = line_height;
    let code_top = area.y + header_height;
    let line_count = code_line_count(text);
    let total = header_height + line_height * line_count as f32;
    let tab_width = ctx.tab_width;
    let key = CodeBlockMetricKey {
        block_id,
        width_bits: area.width.to_bits(),
        wrap: false,
        tab_width,
        font_size_bits: font_size.to_bits(),
        cell_w_bits: cell_w.to_bits(),
    };
    let max_cells = {
        let metric = ctx
            .cache
            .code_block_metrics(key, || CodeBlockMetric::Unwrapped {
                max_cells: text
                    .split_inclusive('\n')
                    .map(|line| {
                        let expanded =
                            qmdv_core::lines::expand_tabs(line.trim_end_matches('\n'), tab_width);
                        crate::code::code_line_cells(&expanded)
                    })
                    .max()
                    .unwrap_or(0),
            });
        match metric {
            CodeBlockMetric::Unwrapped { max_cells } => *max_cells,
            _ => unreachable!("unwrapped code metric key"),
        }
    };
    let raw_width = max_cells as f32 * cell_w;
    let scrollable = raw_width > area.width;
    let content_width = if scrollable {
        raw_width + H_SCROLL_PAD
    } else {
        raw_width
    };
    let max_scroll = (content_width - area.width).max(0.0);
    let h_region = scrollable.then_some(block_id);
    if scrollable {
        ctx.h_regions.push(HScrollRegion {
            id: block_id,
            x: area.x,
            y: code_top,
            width: area.width,
            height: line_count as f32 * line_height,
            content_width,
            max_scroll,
            scroll_x: 0.0,
        });
    }
    let scroll_x = if ctx.full_copy {
        0.0
    } else {
        ctx.h_scrolls
            .get(&block_id)
            .copied()
            .filter(|scroll_x| scroll_x.is_finite())
            .unwrap_or(0.0)
            .clamp(0.0, max_scroll)
    };
    let col_window = if ctx.full_copy {
        None
    } else {
        column_window(scroll_x, area.width.max(1.0), cell_w)
    };
    let first = (((ctx.y_range.start - code_top) / line_height)
        .floor()
        .max(0.0) as usize)
        .saturating_sub(1);
    let last =
        (((ctx.y_range.end - code_top) / line_height).ceil().max(0.0) as usize + 2).min(line_count);
    let header_visible = area.y + header_height >= ctx.y_range.start - line_height
        && area.y <= ctx.y_range.end + line_height;
    if !header_visible && first >= last {
        return total;
    }
    if header_visible {
        push_code_block_header(ctx, block_id, lang, filename, area, out);
    }
    if first >= last {
        return total;
    }
    let (source, job) =
        ctx.code_styles
            .highlight_for(block_id, text, lang, ctx.theme.dark, tab_width);
    let span_rows = job
        .as_ref()
        .map(|job| job.spans_for_range(&source, first, last));
    for row in first..last {
        let display = source
            .display_line(row, tab_width)
            .unwrap_or(std::borrow::Cow::Borrowed(""));
        let spans = span_rows
            .as_ref()
            .and_then(|rows| rows.get(row - first))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let before = out.len();
        shape_code_row(
            ctx.fonts,
            CodeRowSpec {
                text: &display,
                spans,
                x: area.x,
                top: code_top + row as f32 * line_height,
                width: area.width.max(1.0),
                font_size,
                font_weight: ctx.theme.font_weight,
                line_height,
                wrap: false,
                default_color: ctx.theme.code_text,
                block: ctx.block,
                h_region,
                row: Some(row),
                background: Some(ctx.theme.code_bg),
                row_window: None,
                col_window,
            },
            out,
        );
        tag_code_block_source(&source, block_id, row, &mut out[before..]);
    }
    total
}

/// Tag shaped fragments of a Markdown fenced code block row with the source
/// block id and byte range inside the block's plain text.
pub(super) fn tag_code_block_source(
    source: &LineSource,
    block_id: usize,
    row: usize,
    lines: &mut [Line],
) {
    let Some(row_range) = source.line_byte_range(row) else {
        return;
    };
    let mut cursor = row_range.start;
    for line in lines {
        for frag in &mut line.fragments {
            let len = frag.byte_range.end.saturating_sub(frag.byte_range.start);
            let end = (cursor + len).min(row_range.end);
            let start = cursor.min(end);
            frag.source_span = Some((block_id, start..end));
            cursor = end;
        }
    }
}

/// Push the header row of a Markdown code block: filename/language label on
/// the left and an icon-only copy button anchored to the viewport's right
/// edge (the header never scrolls horizontally).
pub(super) fn push_code_block_header(
    ctx: &mut Ctx,
    block_id: usize,
    lang: &str,
    filename: Option<&str>,
    area: Area,
    out: &mut Vec<Line>,
) {
    let font_size = ctx.theme.base_font_size;
    let line_height = ctx.theme.line_height_for(font_size);
    let header_height = line_height;
    let header_spec = TextSpec::new(font_size * 0.85, ctx.theme.code_line_number);
    let default_style = TextStyle::default();
    let bold_style = TextStyle {
        bold: true,
        ..TextStyle::default()
    };
    let mut runs = Vec::new();
    let filename = filename.filter(|name| !name.is_empty());
    match filename {
        Some(name) => {
            runs.push(Run {
                text: name.to_owned(),
                style: bold_style,
                link: None,
                source_span: None,
            });
            if !lang.is_empty() {
                runs.push(Run {
                    text: format!(" {lang}"),
                    style: default_style,
                    link: None,
                    source_span: None,
                });
            }
        }
        None if !lang.is_empty() => runs.push(Run {
            text: lang.to_owned(),
            style: default_style,
            link: None,
            source_span: None,
        }),
        None => runs.push(Run {
            text: "text".to_owned(),
            style: default_style,
            link: None,
            source_span: None,
        }),
    }
    let padding = (8.0 * (font_size / 16.0).clamp(0.5, 4.0)).clamp(4.0, 32.0);
    let button_size = header_height.min(area.width.max(1.0));
    let copy_rect = crate::Rect::new(
        area.x + area.width - padding - button_size,
        area.y,
        button_size,
        header_height,
    );
    let (left_lines, _) = shape_runs_all(
        ctx,
        &runs,
        Area {
            x: area.x,
            y: area.y,
            width: (area.width - button_size - padding * 2.0).max(1.0),
        },
        header_spec,
        None,
    );
    let header_fragments = left_lines
        .into_iter()
        .next()
        .map(|line| line.fragments)
        .unwrap_or_default();
    let decorations = vec![Decoration::fill(
        area.x,
        header_height - 1.0,
        area.width,
        1.0,
        ctx.theme.table_border,
    )];
    out.push(Line {
        y: area.y,
        height: header_height,
        x: area.x,
        block: ctx.block,
        source_row: None,
        x_range: None,
        h_region: None,
        fragments: header_fragments,
        background: Some(ctx.theme.table_header_bg),
        left_bars: Vec::new(),
        rule: false,
        marker: None,
        decorations,
        details: None,
        image: None,
        maths: Vec::new(),
        code_copy: Some(CodeCopy {
            block: block_id,
            rect: copy_rect,
        }),
        logical: ctx.take_logical(),
        soft_break: false,
    });
}

/// Number of visual lines in a code block (a trailing newline does not add an
/// extra line).
pub(super) fn code_line_count(text: &str) -> usize {
    text.split_inclusive('\n').count().max(1)
}

/// Layout a nested block sequence, virtualizing using cached heights.
pub(super) fn layout_blocks(
    ctx: &mut Ctx,
    blocks: &[Block],
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let overscan = overscan(ctx.theme);
    let mut cur_y = area.y;
    for block in blocks {
        let known = ctx.cache.height(block.id);
        // No early `break`; off-screen blocks only contribute their height.
        if cur_y + known < ctx.y_range.start - overscan || cur_y > ctx.y_range.end + overscan {
            cur_y += known;
            continue;
        }
        let h = layout_block(
            ctx,
            block,
            Area {
                x: area.x,
                y: cur_y,
                width: area.width,
            },
            out,
        );
        ctx.cache.set_measured(block.id, h);
        cur_y += h;
    }
    cur_y - area.y
}

/// Estimate a block's height without shaping (includes the block gap).
pub fn estimate_block_height(
    block: &Block,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
) -> f32 {
    estimate_block_height_with_cell_width(block, width, theme, media, wrap, None)
}

/// Like [`estimate_block_height`], with an optional measured monospace cell
/// width (physical px) used by wrapped code block estimates.
pub fn estimate_block_height_with_cell_width(
    block: &Block,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
    mono_cell_w: Option<f32>,
) -> f32 {
    estimate_block_height_with_options(block, width, theme, media, wrap, mono_cell_w, false)
}

/// Like [`estimate_block_height_with_cell_width`], with the hard-break
/// setting. `width` is the text width inside the page margins.
pub fn estimate_block_height_with_options(
    block: &Block,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
    mono_cell_w: Option<f32>,
    hard_breaks: bool,
) -> f32 {
    let mut scratch = Vec::new();
    let height = estimate_into(
        block,
        width,
        theme,
        media,
        wrap,
        mono_cell_w,
        hard_breaks,
        &mut scratch,
    );
    height.max(0.0)
}

/// Recursively compute estimates, storing each block's height by id.
#[allow(clippy::too_many_arguments)]
pub(super) fn estimate_into(
    block: &Block,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
    mono_cell_w: Option<f32>,
    hard_breaks: bool,
    estimates: &mut Vec<f32>,
) -> f32 {
    let content = match &block.kind {
        BlockKind::Heading { level, inlines, .. } => {
            let font_size = theme.heading_font_size(*level);
            estimate_inline_height(inlines, width, font_size, theme, hard_breaks, false)
                .max(theme.line_height_for(font_size))
        }
        BlockKind::Paragraph { inlines, .. } => {
            estimate_paragraph(inlines, width, theme, media, hard_breaks)
        }
        BlockKind::List { items, .. } => {
            let item_width = (width - indent_step(theme)).max(1.0);
            items
                .iter()
                .flat_map(|i| &i.blocks)
                .map(|b| {
                    estimate_into(
                        b,
                        item_width,
                        theme,
                        media,
                        wrap,
                        mono_cell_w,
                        hard_breaks,
                        estimates,
                    )
                })
                .sum()
        }
        BlockKind::Quote { kind, blocks } => {
            let inner_width = (width - indent_step(theme)).max(1.0);
            let title = if kind.is_alert() {
                theme.line_height_for(theme.base_font_size)
            } else {
                0.0
            };
            title
                + blocks
                    .iter()
                    .map(|b| {
                        estimate_into(
                            b,
                            inner_width,
                            theme,
                            media,
                            wrap,
                            mono_cell_w,
                            hard_breaks,
                            estimates,
                        )
                    })
                    .sum::<f32>()
        }
        BlockKind::Details {
            summary,
            blocks,
            open,
        } => {
            let summary_height = estimate_inline_height(
                summary,
                width,
                theme.base_font_size,
                theme,
                hard_breaks,
                false,
            )
            .max(theme.line_height_for(theme.base_font_size));
            if *open {
                let inner_width = (width - indent_step(theme)).max(1.0);
                summary_height
                    + blocks
                        .iter()
                        .map(|b| {
                            estimate_into(
                                b,
                                inner_width,
                                theme,
                                media,
                                wrap,
                                mono_cell_w,
                                hard_breaks,
                                estimates,
                            )
                        })
                        .sum::<f32>()
            } else {
                summary_height
            }
        }
        BlockKind::CodeBlock { text, .. } => {
            // One extra line for the header row (file name / copy label).
            let line_height = theme.line_height_for(theme.base_font_size);
            let rows = if wrap {
                let cell_w = mono_cell_w
                    .filter(|w| w.is_finite() && *w > 0.0)
                    .unwrap_or(theme.base_font_size * 0.6);
                let cell_w = if cell_w.is_finite() && cell_w > 0.0 {
                    cell_w
                } else {
                    1.0
                };
                let max_cells = ((width / cell_w).floor() as usize).max(1);
                // `wrapped_row_count` expands tabs at the same tab stops as
                // the rendered display lines before wrapping.
                text.split_inclusive('\n')
                    .map(|line| {
                        crate::code::wrapped_row_count(line.trim_end_matches('\n'), max_cells)
                    })
                    .sum::<usize>()
                    .max(1)
            } else {
                code_line_count(text)
            };
            line_height * (rows + 1) as f32
        }
        BlockKind::MathBlock { tex } => estimate_math_height(tex, theme),
        BlockKind::Mermaid { source } => estimate_mermaid_height(source, width, theme),
        BlockKind::Rule => theme.line_height_for(theme.base_font_size),
        BlockKind::RawHtml { text } => {
            theme.line_height_for(theme.base_font_size) * text.lines().count().max(1) as f32
        }
        BlockKind::Table { header, rows, .. } => {
            estimate_table_height(header, rows, width, theme, wrap, hard_breaks)
        }
    };
    let height = content + theme.block_gap;
    if estimates.len() <= block.id {
        estimates.resize(block.id + 1, 0.0);
    }
    estimates[block.id] = height;
    height
}

/// Estimated paragraph height, including block-level images.
pub(super) fn estimate_paragraph(
    inlines: &[Inline],
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    hard_breaks: bool,
) -> f32 {
    let mut image_height = 0.0f32;
    let mut images = Vec::new();
    collect_images(inlines, &mut images);
    for image in images {
        let metrics = image_metrics(media, &image.url, image.width, image.height, width, false);
        image_height += metrics.height + IMAGE_PAD * 2.0;
    }
    for inline in inlines {
        if let Inline::Math(math) = inline {
            if math.display {
                image_height += estimate_math_height(&math.tex, theme);
            }
        }
    }
    let text_height = estimate_inline_height(
        inlines,
        width,
        theme.base_font_size,
        theme,
        hard_breaks,
        true,
    );
    (text_height + image_height).max(theme.line_height_for(theme.base_font_size))
}

/// Collect every [`Inline::Image`] in an inline tree (including images nested
/// inside links / emphasis containers used by README badges).
pub(super) fn collect_images<'a>(inlines: &'a [Inline], out: &mut Vec<&'a ImageInline>) {
    for inline in inlines {
        match inline {
            Inline::Image(image) => out.push(image),
            Inline::Link(link) => collect_images(&link.children, out),
            Inline::Strong(children)
            | Inline::Emphasis(children)
            | Inline::Strikethrough(children)
            | Inline::Kbd(children)
            | Inline::Superscript(children)
            | Inline::Subscript(children) => collect_images(children, out),
            _ => {}
        }
    }
}

/// Estimated height of inline content, optionally splitting single newlines
/// into separate lines when `hard_breaks` is enabled. `skip_media` drops
/// block-level images / display math (estimated separately by paragraphs).
pub(super) fn estimate_inline_height(
    inlines: &[Inline],
    width: f32,
    font_size: f32,
    theme: &Theme,
    hard_breaks: bool,
    skip_media: bool,
) -> f32 {
    let chars_per_line = (width / (font_size * 0.6)).max(1.0);
    let line_height = theme.line_height_for(font_size);
    let segments = inline_unit_segments_filtered(inlines, hard_breaks, skip_media);
    let segment_count = segments.len();
    let mut lines = 0.0f32;
    for (index, units) in segments.into_iter().enumerate() {
        if units == 0 {
            // Interior empty segments are real blank lines (matching
            // `shape_runs_all`); leading/trailing ones are only separators.
            if index > 0 && index + 1 < segment_count {
                lines += 1.0;
            }
            continue;
        }
        lines += (units as f32 / chars_per_line).ceil().max(1.0);
    }
    lines * line_height
}

/// Cheap formula height estimate (no font shaping) used for off-screen blocks.
pub(super) fn estimate_math_height(tex: &str, theme: &Theme) -> f32 {
    let base = theme.base_font_size;
    match qmdv_math::parse(tex) {
        Ok(expr) => {
            let boxed = qmdv_math::layout(&expr, &qmdv_math::ApproxMeasurer, base);
            (boxed.height + boxed.depth + 2.0).max(theme.line_height_for(base))
        }
        Err(_) => theme.line_height_for(base),
    }
}

/// Cheap Mermaid height estimate (parses + lays out with the deterministic
/// measurer; no rasterization) used for off-screen blocks.
pub(super) fn estimate_mermaid_height(source: &str, width: f32, theme: &Theme) -> f32 {
    let base = theme.base_font_size;
    let line_height = theme.line_height_for(base);
    let Ok(diagram) = qmdv_mermaid::parse(source) else {
        return line_height * (source.lines().count().max(1) + 1) as f32;
    };
    let mut layout = qmdv_mermaid::layout_diagram(&diagram, &qmdv_mermaid::ApproxMeasurer, base);
    if width > 48.0 && layout.width > width {
        let scale = (width / layout.width).clamp(0.15, 1.0);
        qmdv_mermaid::scale_layout(&mut layout, scale);
    }
    if !layout.width.is_finite() || !layout.height.is_finite() {
        return line_height;
    }
    let height = (layout.height.ceil() + 4.0).max(line_height);
    if height > 4096.0 {
        return line_height * (source.lines().count().max(1) + 1) as f32;
    }
    height
}
