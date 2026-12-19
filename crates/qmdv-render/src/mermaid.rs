//! Mermaid rasterization (Pure Rust: parser + layout + cosmit-text + tiny-skia).
//!
//! Parsing and layout are done synchronously during the document layout pass so
//! a diagram's final height is known on the first frame (no jumping). The
//! resulting raster is stored in the shared media LRU keyed by
//! `(source hash, base size, raster size, dark)` — the same 10 MB budget as
//! images and math.
//!
//! Any parse/layout/oversize failure is returned as a string; the document
//! layout then falls back to a highlighted `mermaid` code block.

use std::cell::RefCell;
use std::sync::Arc;

use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, Weight, Wrap};
use qmdv_mermaid::{
    DiagramLayout, GroupFrame, LayoutEdge, NodeShape, RectF, TextMeasurer, TextRole, TextRun,
};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::draw::{self, Clip, Rect};
use crate::fonts::Fonts;
use crate::image_cache::{DecodedImage, MermaidKey};
use crate::media::{SharedImages, content_hash};
use crate::theme::{Color, Theme};

/// Largest raster dimension accepted for one diagram.
pub const MAX_MERMAID_RASTER: u32 = 4096;
/// Largest pixel count accepted for one diagram (8 MB RGBA, fits the LRU).
pub const MAX_MERMAID_PIXELS: u32 = 2_000_000;
/// Transparent padding around the rasterized diagram.
pub const MERMAID_PAD: f32 = 2.0;

/// A rasterized diagram.
#[derive(Debug, Clone)]
pub struct MermaidRender {
    pub image: Arc<DecodedImage>,
    /// Raster width / height in logical pixels (padding included).
    pub width: f32,
    pub height: f32,
    pub pad: f32,
}

/// Cache key of the SVG raster produced by the bundled mermaid.js engine
/// (executed in the OS WebView by `qmdv-app`).
///
/// The Pure Rust fallback uses [`crate::mermaid::render_mermaid`] under a
/// different hash, so the two engines never collide in the shared LRU.
pub fn svg_mermaid_key(source: &str, width: u32, height: u32, dark: bool) -> MermaidKey {
    MermaidKey {
        source_hash: content_hash(&[source.as_bytes(), b"qmdv-mermaid-svg-v1"]),
        width,
        height,
        dark,
    }
}

/// A request for the app's WebView renderer (mermaid.js → SVG).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MermaidRequest {
    /// Cache key the resulting SVG raster must be stored under.
    pub key: MermaidKey,
    pub source: String,
    /// Raster target size (the Pure Rust layout's reserved box).
    pub width: u32,
    pub height: u32,
    pub dark: bool,
}

/// Text measurer backed by a [`Fonts`] instance.
pub struct CosmicMeasurer<'a> {
    fonts: RefCell<&'a mut Fonts>,
}

impl<'a> CosmicMeasurer<'a> {
    pub fn new(fonts: &'a mut Fonts) -> Self {
        Self {
            fonts: RefCell::new(fonts),
        }
    }
}

impl TextMeasurer for CosmicMeasurer<'_> {
    fn measure(&self, text: &str, size: f32, bold: bool) -> (f32, f32) {
        if text.is_empty() {
            return (0.0, size * 1.25);
        }
        let size = size.clamp(1.0, 2048.0);
        let mut attrs = Attrs::new().family(Family::SansSerif);
        if bold {
            attrs = attrs.weight(Weight::BOLD);
        }
        let mut buffer = Buffer::new_empty(Metrics::new(size, size * 1.25));
        {
            let mut fonts = self.fonts.borrow_mut();
            let font_system = fonts.font_system_mut();
            buffer.set_wrap(font_system, Wrap::None);
            buffer.set_size(font_system, Some(1_000_000.0), None);
            buffer.set_text(font_system, text, &attrs, Shaping::Advanced, None);
        }
        buffer
            .layout_runs()
            .next()
            .map(|run| (run.line_w, run.line_height))
            .unwrap_or((text.chars().count() as f32 * 0.55 * size, size * 1.25))
    }
}

/// Reserved raster size of a diagram without rasterizing it (used by layout to
/// check the mermaid.js LRU before paying for the Pure Rust raster).
#[derive(Debug, Clone, Copy)]
pub struct MermaidMeasure {
    pub raster_width: u32,
    pub raster_height: u32,
}

fn prepare_mermaid(
    fonts: &mut Fonts,
    source: &str,
    base_px: f32,
    max_width: f32,
) -> Result<(DiagramLayout, u32, u32, f32), String> {
    let diagram = qmdv_mermaid::parse(source).map_err(|error| error.to_string())?;
    let base_px = base_px.clamp(8.0, 64.0);
    let mut layout = {
        let measurer = CosmicMeasurer::new(fonts);
        qmdv_mermaid::layout_diagram(&diagram, &measurer, base_px)
    };
    if !layout.width.is_finite() || !layout.height.is_finite() {
        return Err("図のレイアウト結果が不正です".to_owned());
    }
    if max_width > 48.0 && layout.width > max_width {
        let scale = (max_width / layout.width).clamp(0.15, 1.0);
        qmdv_mermaid::scale_layout(&mut layout, scale);
    }
    if damage(&layout) {
        return Err("図のレイアウト結果が不正です".to_owned());
    }

    let raster_width = (layout.width.ceil() as u32).saturating_add((MERMAID_PAD * 2.0) as u32);
    let raster_height = (layout.height.ceil() as u32).saturating_add((MERMAID_PAD * 2.0) as u32);
    if raster_width < 2
        || raster_height < 2
        || raster_width > MAX_MERMAID_RASTER
        || raster_height > MAX_MERMAID_RASTER
        || raster_width.saturating_mul(raster_height) > MAX_MERMAID_PIXELS
    {
        return Err("図が大きすぎるため表示できません".to_owned());
    }
    Ok((layout, raster_width, raster_height, base_px))
}

/// Lay out a diagram and report its reserved raster size (no rasterization).
pub fn measure_mermaid(
    fonts: &mut Fonts,
    source: &str,
    base_px: f32,
    max_width: f32,
) -> Result<MermaidMeasure, String> {
    let (_, raster_width, raster_height, _) = prepare_mermaid(fonts, source, base_px, max_width)?;
    Ok(MermaidMeasure {
        raster_width,
        raster_height,
    })
}

/// Parse, lay out and rasterize one Mermaid diagram.
///
/// `max_width` is the available content width: wider diagrams are re-laid out
/// with a proportionally smaller base font so they fit the viewport.
pub fn render_mermaid(
    fonts: &mut Fonts,
    images: Option<&SharedImages>,
    source: &str,
    theme: &Theme,
    base_px: f32,
    max_width: f32,
) -> Result<MermaidRender, String> {
    let (layout, raster_width, raster_height, base_px) =
        prepare_mermaid(fonts, source, base_px, max_width)?;

    let key = MermaidKey {
        source_hash: content_hash(&[
            source.as_bytes(),
            &base_px.to_bits().to_le_bytes(),
            &[u8::from(theme.dark)],
        ]),
        width: raster_width,
        height: raster_height,
        dark: theme.dark,
    };
    if let Some(shared) = images {
        if let Some(image) = shared.cached_mermaid(&key) {
            return Ok(MermaidRender {
                image,
                width: raster_width as f32,
                height: raster_height as f32,
                pad: MERMAID_PAD,
            });
        }
    }

    let mut pixmap = Pixmap::new(raster_width, raster_height)
        .ok_or_else(|| "図の描画領域を確保できません".to_owned())?;
    let clip = Clip::from_rect(
        Rect::new(0.0, 0.0, raster_width as f32, raster_height as f32),
        &pixmap,
    );
    draw_layout(
        fonts,
        &mut pixmap,
        &layout,
        MERMAID_PAD,
        MERMAID_PAD,
        theme,
        &clip,
    );
    let pixels = unpremultiply(pixmap.take());
    let image = Arc::new(
        DecodedImage::new(raster_width, raster_height, pixels)
            .ok_or_else(|| "図のラスタサイズが不正です".to_owned())?,
    );
    if let Some(shared) = images {
        shared.insert_mermaid(key, image.clone());
    }
    Ok(MermaidRender {
        image,
        width: raster_width as f32,
        height: raster_height as f32,
        pad: MERMAID_PAD,
    })
}

fn damage(layout: &DiagramLayout) -> bool {
    !layout.width.is_finite()
        || !layout.height.is_finite()
        || layout.width <= 0.0
        || layout.height <= 0.0
        || layout.width > 20_000.0
        || layout.height > 20_000.0
}

fn unpremultiply(mut pixels: Vec<u8>) -> Vec<u8> {
    for chunk in pixels.chunks_exact_mut(4) {
        let alpha = chunk[3] as u32;
        if alpha == 0 {
            chunk[0] = 0;
            chunk[1] = 0;
            chunk[2] = 0;
        } else if alpha < 255 {
            for channel in &mut chunk[..3] {
                *channel = (u32::from(*channel) * 255)
                    .checked_div(alpha)
                    .unwrap_or(0)
                    .min(255) as u8;
            }
        }
    }
    pixels
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

fn draw_layout(
    fonts: &mut Fonts,
    pixmap: &mut Pixmap,
    layout: &DiagramLayout,
    ox: f32,
    oy: f32,
    theme: &Theme,
    clip: &Clip,
) {
    // Groups sit under everything else.
    for group in &layout.groups {
        let rect = group.rect;
        match group.kind {
            GroupFrame::Note => {
                fill_round_rect(
                    pixmap,
                    ox + rect.x,
                    oy + rect.y,
                    rect.w,
                    rect.h,
                    3.0,
                    theme.mermaid_note_bg,
                );
                stroke_round_rect(
                    pixmap,
                    ox + rect.x,
                    oy + rect.y,
                    rect.w,
                    rect.h,
                    3.0,
                    theme.mermaid_note_border,
                    1.0,
                    group.dashed,
                );
            }
            GroupFrame::Subgraph | GroupFrame::Sequence => {
                if group.kind == GroupFrame::Subgraph {
                    fill_round_rect(
                        pixmap,
                        ox + rect.x,
                        oy + rect.y,
                        rect.w,
                        rect.h,
                        6.0,
                        theme.mermaid_cluster_bg,
                    );
                }
                stroke_round_rect(
                    pixmap,
                    ox + rect.x,
                    oy + rect.y,
                    rect.w,
                    rect.h,
                    6.0,
                    theme.mermaid_cluster_border,
                    1.2,
                    group.dashed,
                );
            }
        }
    }

    // Guides (gantt grid, class separators, sequence else lines).
    for guide in &layout.guides {
        draw_polyline(pixmap, guide, ox, oy, theme.mermaid_grid, clip);
    }

    // Sequence-diagram lifelines are dashed (they are not guides in Mermaid).
    for lifeline in &layout.lifelines {
        if lifeline.bottom > lifeline.top {
            draw_dashed_line(
                pixmap,
                (ox + lifeline.x, oy + lifeline.top),
                (ox + lifeline.x, oy + lifeline.bottom),
                theme.mermaid_grid,
                1.2,
                clip,
            );
        }
    }

    // Edges under the node boxes.
    for edge in &layout.edges {
        draw_polyline(pixmap, edge, ox, oy, theme.mermaid_edge, clip);
    }

    // Gantt bars.
    for bar in &layout.bars {
        let rect = bar.rect;
        let color = palette(theme, bar.color);
        fill_round_rect(pixmap, ox + rect.x, oy + rect.y, rect.w, rect.h, 3.0, color);
    }

    // Pie chart.
    if let Some(pie) = &layout.pie {
        for slice in &pie.slices {
            let color = palette(theme, slice.color);
            let path = pie_slice_path(
                ox + pie.center.x,
                oy + pie.center.y,
                pie.radius,
                slice.start,
                slice.end,
            );
            if let Some(path) = path {
                fill_path(pixmap, &path, color);
            }
        }
        // White separators keep adjacent slices visually distinct.
        for slice in &pie.slices {
            let color = theme.background;
            let path = pie_slice_path(
                ox + pie.center.x,
                oy + pie.center.y,
                pie.radius,
                slice.start,
                slice.end,
            );
            if let Some(path) = path {
                stroke_path(pixmap, &path, color, 1.5, false);
            }
        }
        let path = PathBuilder::from_circle(ox + pie.center.x, oy + pie.center.y, pie.radius);
        if let Some(path) = path {
            stroke_path(pixmap, &path, theme.mermaid_node_border, 1.2, false);
        }
    }

    // Nodes.
    for node in &layout.nodes {
        let rect = node.rect;
        let path = node_path(ox + rect.x, oy + rect.y, rect.w, rect.h, node.shape);
        if let Some(path) = path {
            if node.filled {
                fill_path(pixmap, &path, theme.mermaid_node_border);
            } else {
                fill_path(pixmap, &path, theme.mermaid_node_bg);
                stroke_path(pixmap, &path, theme.mermaid_node_border, 1.3, false);
            }
        }
    }

    // Legend swatches.
    for item in &layout.legend {
        let rect = item.rect;
        fill_round_rect(
            pixmap,
            ox + rect.x,
            oy + rect.y,
            rect.w,
            rect.h,
            2.0,
            palette(theme, item.color),
        );
    }

    // Text on top.
    for run in &layout.texts {
        let color = text_color(run.role, theme);
        draw_text(fonts, pixmap, run, ox, oy, color, clip);
    }
}

fn text_color(role: TextRole, theme: &Theme) -> Color {
    match role {
        TextRole::Node | TextRole::Legend | TextRole::Note | TextRole::Member => {
            theme.mermaid_node_text
        }
        TextRole::EdgeLabel | TextRole::Axis | TextRole::GroupTitle => theme.mermaid_edge_label,
        TextRole::Title | TextRole::Section => theme.mermaid_title,
    }
}

fn palette(theme: &Theme, index: usize) -> Color {
    theme.mermaid_palette[index % theme.mermaid_palette.len()]
}

fn tiny(color: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(color.r, color.g, color.b, color.a)
}

fn fill_path(pixmap: &mut Pixmap, path: &tiny_skia::Path, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(tiny(color));
    paint.anti_alias = true;
    pixmap.fill_path(path, &paint, FillRule::Winding, Transform::identity(), None);
}

fn stroke_path(
    pixmap: &mut Pixmap,
    path: &tiny_skia::Path,
    color: Color,
    width: f32,
    dashed: bool,
) {
    let mut paint = Paint::default();
    paint.set_color(tiny(color));
    paint.anti_alias = true;
    if dashed {
        // tiny-skia has no dash pattern: stroke the path as short segments.
        let _ = paint;
        return;
    }
    let stroke = Stroke {
        width,
        line_cap: tiny_skia::LineCap::Round,
        line_join: tiny_skia::LineJoin::Round,
        ..Stroke::default()
    };
    pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
}

fn fill_round_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    if let Some(path) = round_rect_path(x, y, w, h, radius) {
        fill_path(pixmap, &path, color);
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_round_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: Color,
    width: f32,
    dashed: bool,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    if dashed {
        stroke_dashed_rect(pixmap, x, y, w, h, color, width);
        return;
    }
    if let Some(path) = round_rect_path(x, y, w, h, radius) {
        stroke_path(pixmap, &path, color, width, false);
    }
}

fn round_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<tiny_skia::Path> {
    let radius = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    let mut builder = PathBuilder::new();
    builder.move_to(x + radius, y);
    builder.line_to(x + w - radius, y);
    builder.quad_to(x + w, y, x + w, y + radius);
    builder.line_to(x + w, y + h - radius);
    builder.quad_to(x + w, y + h, x + w - radius, y + h);
    builder.line_to(x + radius, y + h);
    builder.quad_to(x, y + h, x, y + h - radius);
    builder.line_to(x, y + radius);
    builder.quad_to(x, y, x + radius, y);
    builder.close();
    builder.finish()
}

fn node_path(x: f32, y: f32, w: f32, h: f32, shape: NodeShape) -> Option<tiny_skia::Path> {
    match shape {
        NodeShape::Rect => Some(PathBuilder::from_rect(tiny_skia::Rect::from_xywh(
            x, y, w, h,
        )?)),
        NodeShape::Round => round_rect_path(x, y, w, h, 7.0),
        NodeShape::Diamond => {
            let mut builder = PathBuilder::new();
            builder.move_to(x + w * 0.5, y);
            builder.line_to(x + w, y + h * 0.5);
            builder.line_to(x + w * 0.5, y + h);
            builder.line_to(x, y + h * 0.5);
            builder.close();
            builder.finish()
        }
        NodeShape::Circle => PathBuilder::from_circle(x + w * 0.5, y + h * 0.5, w.min(h) * 0.5),
    }
}

fn draw_polyline(
    pixmap: &mut Pixmap,
    edge: &LayoutEdge,
    ox: f32,
    oy: f32,
    color: Color,
    clip: &Clip,
) {
    if edge.points.len() < 2 {
        return;
    }
    let width = if edge.thick { 2.4 } else { 1.2 };
    for pair in edge.points.windows(2) {
        let start = (ox + pair[0].x, oy + pair[0].y);
        let end = (ox + pair[1].x, oy + pair[1].y);
        if edge.dashed {
            draw_dashed_line(pixmap, start, end, color, width, clip);
        } else {
            draw_line(pixmap, start, end, color, width, clip);
        }
    }
    if edge.arrow {
        let (Some(last), Some(previous)) = (edge.points.last(), edge.points.iter().rev().nth(1))
        else {
            return;
        };
        draw_arrow_head(
            pixmap,
            (ox + previous.x, oy + previous.y),
            (ox + last.x, oy + last.y),
            color,
            if edge.thick { 9.0 } else { 7.0 },
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_line(
    pixmap: &mut Pixmap,
    start: (f32, f32),
    end: (f32, f32),
    color: Color,
    thickness: f32,
    clip: &Clip,
) {
    let thickness = thickness.max(1.0);
    if !(start.0.is_finite()
        && start.1.is_finite()
        && end.0.is_finite()
        && end.1.is_finite()
        && thickness.is_finite())
    {
        return;
    }
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    // Cap the stamping loop so a degenerate segment can never hang the render.
    let steps = (dx.abs().max(dy.abs()).ceil() as i64).clamp(1, 16_384) as i32;
    let half = thickness * 0.5;
    for step in 0..=steps {
        let t = step as f32 / steps as f32;
        let x = start.0 + dx * t - half;
        let y = start.1 + dy * t - half;
        draw::fill_rect_rgba(pixmap, x, y, thickness, thickness, color, clip);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_dashed_line(
    pixmap: &mut Pixmap,
    start: (f32, f32),
    end: (f32, f32),
    color: Color,
    thickness: f32,
    clip: &Clip,
) {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let length = (dx * dx + dy * dy).sqrt();
    if !length.is_finite() || !thickness.is_finite() || length < 0.5 {
        return;
    }
    let dash = 5.0f32;
    let gap = 4.0f32;
    let mut travelled = 0.0f32;
    // Bound the dash loop even for a pathological (huge) segment.
    let mut dashes = 0;
    while travelled < length {
        if dashes >= 100_000 {
            break;
        }
        dashes += 1;
        let dash_end = (travelled + dash).min(length);
        let t0 = travelled / length;
        let t1 = dash_end / length;
        draw_line(
            pixmap,
            (start.0 + dx * t0, start.1 + dy * t0),
            (start.0 + dx * t1, start.1 + dy * t1),
            color,
            thickness,
            clip,
        );
        travelled += dash + gap;
    }
}

fn stroke_dashed_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Color,
    width: f32,
) {
    let corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)];
    let clip = Clip::from_rect(
        Rect::new(0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32),
        pixmap,
    );
    for pair in corners.windows(2) {
        draw_dashed_line(pixmap, pair[0], pair[1], color, width, &clip);
    }
}

fn draw_arrow_head(pixmap: &mut Pixmap, from: (f32, f32), to: (f32, f32), color: Color, size: f32) {
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let length = (dx * dx + dy * dy).sqrt();
    if length < 0.001 {
        return;
    }
    let ux = dx / length;
    let uy = dy / length;
    let px = -uy;
    let py = ux;
    let base = (to.0 - ux * size, to.1 - uy * size);
    let left = (base.0 + px * size * 0.45, base.1 + py * size * 0.45);
    let right = (base.0 - px * size * 0.45, base.1 - py * size * 0.45);
    let mut builder = PathBuilder::new();
    builder.move_to(to.0, to.1);
    builder.line_to(left.0, left.1);
    builder.line_to(right.0, right.1);
    builder.close();
    if let Some(path) = builder.finish() {
        fill_path(pixmap, &path, color);
    }
}

fn pie_slice_path(cx: f32, cy: f32, radius: f32, start: f32, end: f32) -> Option<tiny_skia::Path> {
    if radius <= 0.0 || !radius.is_finite() || !start.is_finite() || !end.is_finite() {
        return None;
    }
    let mut builder = PathBuilder::new();
    builder.move_to(cx, cy);
    let steps = (((end - start).abs() / std::f32::consts::TAU) * 48.0).ceil() as usize;
    let steps = steps.clamp(2, 96);
    for step in 0..=steps {
        let t = step as f32 / steps as f32;
        let angle = start + (end - start) * t;
        let point = (cx + angle.cos() * radius, cy + angle.sin() * radius);
        builder.line_to(point.0, point.1);
    }
    builder.close();
    builder.finish()
}

fn draw_text(
    fonts: &mut Fonts,
    pixmap: &mut Pixmap,
    run: &TextRun,
    ox: f32,
    oy: f32,
    color: Color,
    clip: &Clip,
) {
    if run.text.is_empty() {
        return;
    }
    let size = run.size.clamp(1.0, 2048.0);
    let mut attrs = Attrs::new().family(Family::SansSerif);
    if run.bold {
        attrs = attrs.weight(Weight::BOLD);
    }
    let mut buffer = Buffer::new_empty(Metrics::new(size, size * 1.25));
    {
        let font_system = fonts.font_system_mut();
        buffer.set_wrap(font_system, Wrap::None);
        buffer.set_size(font_system, Some(1_000_000.0), None);
        buffer.set_text(font_system, &run.text, &attrs, Shaping::Advanced, None);
    }
    let x = ox + run.x;
    let baseline = oy + run.baseline;
    for layout_run in buffer.layout_runs() {
        for glyph in layout_run.glyphs {
            let physical = glyph.physical((x, baseline), 1.0);
            draw::draw_cached_glyph_rgba(
                fonts,
                pixmap,
                physical.cache_key,
                physical.x,
                physical.y,
                color,
                clip,
            );
        }
    }
}

/// Bounding rectangle of a layout (used by tests).
pub fn layout_bounds(layout: &DiagramLayout) -> RectF {
    RectF::new(0.0, 0.0, layout.width, layout.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fonts() -> Option<Fonts> {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        (!fonts.db().is_empty()).then_some(fonts)
    }

    fn non_transparent(pixels: &[u8]) -> usize {
        pixels.chunks_exact(4).filter(|pixel| pixel[3] > 0).count()
    }

    const FLOW: &str = "flowchart TD\nA[開始] --> B{判定}\nB -->|はい| C(処理)\nB -.-> D((終了))\n";
    const SEQ: &str = "sequenceDiagram\nparticipant A\nparticipant B\nA->>B: hello\nB-->>A: world\nNote right of B: note\n";
    const MISC: &[&str] = &[
        "stateDiagram-v2\n[*] --> Idle\nIdle --> Run : start\nRun --> [*]\n",
        "pie title 割合\n\"A\": 30\n\"B\": 70\n",
        "classDiagram\nclass A {\n+field\n}\nclass B\nA <|-- B\n",
        "erDiagram\nCUSTOMER ||--o{ ORDER : places\n",
        "gantt\ntitle 計画\nsection 設計\nA : 2024-01-01, 5d\n",
    ];

    #[test]
    fn rasterizes_flowchart_and_sequence() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        for source in [FLOW, SEQ] {
            let rendered = render_mermaid(
                &mut fonts,
                None,
                source,
                &theme,
                theme.base_font_size,
                800.0,
            )
            .unwrap_or_else(|error| panic!("{source}: {error}"));
            assert!(rendered.image.width() > 0 && rendered.image.height() > 0);
            assert!(
                non_transparent(rendered.image.pixels()) > 50,
                "no pixels for {source}"
            );
        }
    }

    #[test]
    fn rasterizes_every_supported_diagram_kind() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::dark();
        for source in MISC {
            let rendered = render_mermaid(
                &mut fonts,
                None,
                source,
                &theme,
                theme.base_font_size,
                900.0,
            )
            .unwrap_or_else(|error| panic!("{source}: {error}"));
            assert!(
                non_transparent(rendered.image.pixels()) > 20,
                "empty: {source}"
            );
        }
    }

    #[test]
    fn diagrams_are_cached_in_the_shared_lru() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let shared = SharedImages::default();
        let first = render_mermaid(
            &mut fonts,
            Some(&shared),
            FLOW,
            &theme,
            theme.base_font_size,
            800.0,
        )
        .expect("first");
        assert_eq!(shared.cached_media_count(), 1);
        let second = render_mermaid(
            &mut fonts,
            Some(&shared),
            FLOW,
            &theme,
            theme.base_font_size,
            800.0,
        )
        .expect("cached");
        assert!(Arc::ptr_eq(&first.image, &second.image), "cache not reused");
        assert_eq!(shared.cached_media_count(), 1);
        // A zoomed / differently-sized render is a separate entry.
        let scaled = render_mermaid(
            &mut fonts,
            Some(&shared),
            FLOW,
            &theme,
            theme.base_font_size * 1.5,
            800.0,
        )
        .expect("scaled");
        assert!(!Arc::ptr_eq(&first.image, &scaled.image));
        assert_eq!(shared.cached_media_count(), 2);
    }

    #[test]
    fn invalid_sources_return_errors_instead_of_panicking() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        for source in ["", "unknownDiagram\nA --> B", "pie\n"] {
            assert!(
                render_mermaid(
                    &mut fonts,
                    None,
                    source,
                    &theme,
                    theme.base_font_size,
                    800.0,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn wide_diagrams_are_scaled_to_the_available_width() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let source = format!(
            "graph LR\n{}",
            (0..12)
                .map(|index| format!("N{index}[ノード{index}] --> N{}", index + 1))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let rendered = render_mermaid(
            &mut fonts,
            None,
            &source,
            &theme,
            theme.base_font_size,
            420.0,
        )
        .expect("render");
        assert!(
            rendered.width <= 420.0 + MERMAID_PAD * 2.0 + 1.0,
            "not scaled: {}",
            rendered.width
        );
    }

    #[test]
    fn measurer_reports_non_zero_metrics() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let measurer = CosmicMeasurer::new(&mut fonts);
        let (width, height) = measurer.measure("日本語 abc", 16.0, false);
        assert!(width > 0.0 && height > 0.0);
    }
}
