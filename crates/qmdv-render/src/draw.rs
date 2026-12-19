//! Drawing primitives for the XRGB [`CanvasMut`] frame buffer.
//!
//! Drawing works in device (logical pixel) space: document coordinates are
//! translated by the viewport origin and the vertical scroll offset, then
//! clipped to the canvas or an explicit clip rectangle.
//!
//! Offscreen vector rasterization (the Pure Rust Mermaid / math fallbacks)
//! still uses `tiny_skia::Pixmap` because it needs alpha; the `*_rgba` helpers
//! below serve that path.

use tiny_skia::Pixmap;

use crate::canvas::{CanvasMut, CanvasSize};
use crate::fonts::Fonts;
use crate::icons::{Icon, draw_icon_clipped};
use crate::image_cache::DecodedImage;
use crate::layout::{Fragment, Glyph, HScrollRegion, ImagePlacement, Line};
use crate::selection::{CurrentMatch, Highlights, selection_line_span};
use crate::theme::{Color, Theme};

/// A rectangle in device logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Where and how to draw a document slice.
#[derive(Debug, Clone, Copy)]
pub struct Viewport {
    /// Device X origin of the content (e.g. a tab's left edge).
    pub origin_x: f32,
    /// Device Y origin of the content (e.g. a tab's top edge).
    pub origin_y: f32,
    /// Document Y coordinate shown at `origin_y`.
    pub scroll_y: f32,
    /// Content width in logical pixels.
    pub width: f32,
    /// Content height in logical pixels.
    pub height: f32,
    /// Optional clip rectangle in device logical pixels.
    pub clip: Option<Rect>,
}

impl Viewport {
    /// A full-canvas viewport showing document row `scroll_y` at the top.
    pub fn new(width: f32, height: f32, scroll_y: f32) -> Self {
        Self {
            origin_x: 0.0,
            origin_y: 0.0,
            scroll_y,
            width,
            height,
            clip: None,
        }
    }

    pub fn with_origin(mut self, origin_x: f32, origin_y: f32) -> Self {
        self.origin_x = origin_x;
        self.origin_y = origin_y;
        self
    }

    pub fn with_clip(mut self, clip: Rect) -> Self {
        self.clip = Some(clip);
        self
    }
}

/// Draw the given visual lines into `canvas`, which is assumed to already be
/// cleared to the background color.
pub fn draw(
    fonts: &mut Fonts,
    lines: &[Line],
    canvas: &mut CanvasMut<'_>,
    theme: &Theme,
    view: &Viewport,
    highlights: &Highlights<'_>,
) {
    draw_with_regions_at(fonts, lines, canvas, theme, view, highlights, &[], 0);
}

/// Like [`draw_with_regions`], selecting animation frames at `anim_elapsed_ms`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_with_regions_at(
    fonts: &mut Fonts,
    lines: &[Line],
    canvas: &mut CanvasMut<'_>,
    theme: &Theme,
    view: &Viewport,
    highlights: &Highlights<'_>,
    regions: &[HScrollRegion],
    anim_elapsed_ms: u64,
) {
    let base_clip = clip_for(view, canvas);
    for (index, line) in lines.iter().enumerate() {
        let region = line
            .h_region
            .and_then(|id| regions.iter().find(|region| region.id == id));
        let clip = match region {
            Some(region) => region_clip(view, region, base_clip, canvas),
            None => base_clip,
        };
        draw_line(
            fonts,
            canvas,
            line,
            index,
            theme,
            view,
            highlights,
            region,
            &clip,
            &base_clip,
            anim_elapsed_ms,
        );
    }
}

fn region_clip(
    view: &Viewport,
    region: &HScrollRegion,
    base: Clip,
    canvas: &CanvasMut<'_>,
) -> Clip {
    let rect = Rect::new(
        view.origin_x + region.x,
        view.origin_y + region.y - view.scroll_y,
        region.width,
        region.height,
    );
    let local = Clip::from_rect(rect, canvas);
    Clip {
        x0: base.x0.max(local.x0),
        y0: base.y0.max(local.y0),
        x1: base.x1.min(local.x1),
        y1: base.y1.min(local.y1),
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_line(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    line: &Line,
    line_index: usize,
    theme: &Theme,
    view: &Viewport,
    highlights: &Highlights<'_>,
    region: Option<&HScrollRegion>,
    clip: &Clip,
    base_clip: &Clip,
    anim_elapsed_ms: u64,
) {
    let top = (line.y + view.origin_y - view.scroll_y).floor();
    let y0 = top as i32;
    let y1 = (top + line.height).ceil() as i32;
    let height = (y1 - y0).max(0) as u32;

    let origin_x = view.origin_x;
    let scroll_shift = region.map_or(0.0, |region| region.scroll_x);
    let line_origin_x = origin_x - scroll_shift;
    let line_view = Viewport {
        origin_x: line_origin_x,
        ..*view
    };

    // Code-block background band (spans the full content width and stays
    // anchored to the viewport while the block's rows scroll horizontally).
    if let Some(bg) = line.background {
        fill_rect(
            canvas,
            origin_x,
            top,
            view.width,
            height as f32,
            bg,
            base_clip,
        );
    }

    // Quote bars (outermost first; nested quotes add more).
    for bar in &line.left_bars {
        fill_rect(
            canvas,
            line_origin_x + bar.x,
            top,
            bar.thickness,
            height as f32,
            bar.color,
            clip,
        );
    }

    // Cell fills, table grid and inline-code backgrounds sit under the text.
    for decoration in &line.decorations {
        let x = line_origin_x + decoration.x;
        let y = top + decoration.y;
        if decoration.radius > 0.5 {
            fill_round_rect(
                canvas,
                x,
                y,
                decoration.w,
                decoration.h,
                decoration.radius,
                decoration.color,
                clip,
            );
        } else {
            fill_rect(
                canvas,
                x,
                y,
                decoration.w,
                decoration.h,
                decoration.color,
                clip,
            );
        }
    }

    // Selection and search highlights are painted under the glyphs.
    draw_highlights(
        canvas,
        line,
        line_index,
        top,
        line_origin_x,
        theme,
        highlights,
        clip,
    );

    // Horizontal rule through the middle of the line, inset by the margins.
    if line.rule {
        let mid = (top + line.height / 2.0).floor();
        let rule_x = line_origin_x + line.x;
        let rule_w = (line_origin_x + view.width - theme.margin - rule_x).max(0.0);
        fill_rect(canvas, rule_x, mid, rule_w, 1.0, theme.rule, clip);
    }

    // List marker.
    if let Some(marker) = &line.marker {
        for glyph in &marker.glyphs {
            draw_glyph(fonts, canvas, glyph, &line_view, clip);
        }
    }

    // Text fragments. Placeholder captions are hidden once real pixels are
    // available (the image is painted over them below).
    let image_ready = line
        .image
        .as_ref()
        .and_then(|placement| placement.image.as_ref())
        .is_some();
    if !image_ready {
        for fragment in &line.fragments {
            for glyph in &fragment.glyphs {
                draw_glyph(fonts, canvas, glyph, &line_view, clip);
                if glyph.strike {
                    let gy =
                        (glyph.y as f32 + view.origin_y - view.scroll_y - glyph.font_size * 0.25)
                            .round();
                    let gx = glyph.x as f32 + line_origin_x;
                    fill_rect(
                        canvas,
                        gx,
                        gy,
                        glyph.w.ceil().max(1.0),
                        1.0,
                        glyph.color,
                        clip,
                    );
                }
            }
        }
    }

    // Icon-only copy button in a Markdown code-block header.
    if let Some(copy) = line.code_copy {
        let r = copy.rect;
        let inset = (r.width.min(r.height) * 0.24).clamp(1.0, 8.0);
        let size = (r.width.min(r.height) - inset * 2.0).max(1.0);
        draw_icon_clipped(
            canvas,
            clip,
            Icon::Copy,
            origin_x + r.x + inset,
            top + (r.y - line.y) + inset,
            size,
            theme.link,
        );
    }

    // Block-level image (decoded pixels only; the placeholder is drawn by the
    // line decorations + caption fragments).
    if let Some(placement) = &line.image {
        if let Some(image) = &placement.image {
            draw_placement_image(
                canvas,
                image,
                placement,
                top,
                &line_view,
                clip,
                anim_elapsed_ms,
            );
        }
    }

    // Rasterized formulas (inline or display; a line can hold several).
    for placement in &line.maths {
        if let Some(image) = &placement.image {
            let x0 = line_origin_x + placement.x;
            let y0 = top + placement.y;
            // KaTeX PNGs are a HiDPI raster with (usually) the same aspect as
            // the reserved box. Fit them with `contain` so they are never
            // stretched/distorted, and centre the result in the reserved box.
            let (ix, iy, iw, ih) = contain_rect(
                x0,
                y0,
                placement.w,
                placement.h,
                image.width() as f32,
                image.height() as f32,
            );
            blit_image(canvas, image, ix, iy, iw, ih, clip);
        }
    }
}

/// Paint selection and search-hit rectangles beneath a line's glyphs.
#[allow(clippy::too_many_arguments)]
fn draw_highlights(
    canvas: &mut CanvasMut<'_>,
    line: &Line,
    line_index: usize,
    top: f32,
    origin_x: f32,
    theme: &Theme,
    highlights: &Highlights<'_>,
    clip: &Clip,
) {
    if let Some(selection) = highlights.selection {
        // One continuous rectangle per line: per-glyph fills leave thin seams
        // (stray vertical lines) at fractional glyph positions.
        if let Some((left, right)) = selection_line_span(line, line_index, &selection) {
            fill_rect(
                canvas,
                origin_x + left,
                top,
                (right - left).max(1.0),
                line.height,
                theme.selection_bg,
                clip,
            );
        }
    }

    // Code-block header chrome (filename/language) is not part of the
    // searchable source text; never paint search hits on it.
    if line.code_copy.is_none() {
        if let Some(query) = highlights.query.filter(|q| !q.is_empty()) {
            // Match against the visual line's *concatenated* source text, then
            // distribute the hit across the token fragments. Searching each
            // fragment in isolation misses matches that span syntect tokens
            // (`fn main` is two spans on one code row).
            for (frag_index, from, to) in
                line_query_spans_with_options(line, query, highlights.search_options)
            {
                let fragment = &line.fragments[frag_index];
                fill_glyph_range(
                    canvas,
                    fragment,
                    from,
                    to,
                    top,
                    origin_x,
                    line.height,
                    theme.search_highlight,
                    clip,
                );
            }
        }

        // The match the cursor is on gets a stronger color on top of the normal
        // highlight. Layout lines know their top-level block, and code rows know
        // their logical source row, so only the one line holding the match is
        // considered (identical text on a different row stays normal-colored).
        if let Some(current) = highlights
            .current
            .as_ref()
            .filter(|c| c.block == line.block)
        {
            if let Some(row) = line.source_row {
                if current.line_index != Some(row) {
                    return;
                }
            }
            for (frag_index, from, to) in current_match_spans(line, current) {
                let fragment = &line.fragments[frag_index];
                fill_glyph_range(
                    canvas,
                    fragment,
                    from,
                    to,
                    top,
                    origin_x,
                    line.height,
                    theme.search_highlight_current,
                    clip,
                );
            }
        }
    }
}

/// Concatenate a line's active fragment slices and record `(start, len)` for
/// each fragment in the combined string.
fn concat_line_fragments(line: &Line) -> (String, Vec<(usize, usize)>) {
    let mut line_text = String::new();
    let mut bounds: Vec<(usize, usize)> = Vec::with_capacity(line.fragments.len());
    for fragment in &line.fragments {
        let slice = &fragment.text[fragment.byte_range.clone()];
        let start = line_text.len();
        line_text.push_str(slice);
        bounds.push((start, slice.len()));
    }
    (line_text, bounds)
}

/// Clip a byte range in concatenated line coordinates onto each overlapping
/// fragment, returning `(fragment index, from, to)` with fragment-local bytes.
fn range_to_fragment_spans(
    line: &Line,
    bounds: &[(usize, usize)],
    range: std::ops::Range<usize>,
) -> Vec<(usize, usize, usize)> {
    let mut spans = Vec::new();
    for (index, (fragment, (start, len))) in line.fragments.iter().zip(bounds.iter()).enumerate() {
        let end = start + len;
        if range.start >= end || range.end <= *start {
            continue;
        }
        let from = range.start.max(*start) - start + fragment.byte_range.start;
        let to = range.end.min(end) - start + fragment.byte_range.start;
        spans.push((index, from, to));
    }
    spans
}

/// Distribute the active match range across every fragment it intersects on
/// `line`. Matches that cross syntect token or inline-style boundaries are
/// found on the concatenated line text and split per fragment.
pub(crate) fn current_match_spans(
    line: &Line,
    current: &CurrentMatch<'_>,
) -> Vec<(usize, usize, usize)> {
    let (line_text, bounds) = concat_line_fragments(line);
    if line_text.is_empty() || current.range.start >= current.range.end {
        return Vec::new();
    }
    let mut search = 0;
    while let Some(offset) = current
        .line
        .get(search..)
        .and_then(|rest| rest.find(&line_text))
    {
        let base = search + offset;
        let line_end = base + line_text.len();
        let hit_start = current.range.start.max(base);
        let hit_end = current.range.end.min(line_end);
        if hit_start < hit_end {
            return range_to_fragment_spans(line, &bounds, (hit_start - base)..(hit_end - base));
        }
        let step = line_text.chars().next().map_or(1, char::len_utf8);
        search = base + step;
    }
    Vec::new()
}

/// Distribute query matches over a line's fragments.
///
/// The line's fragments are concatenated first, so a match that spans
/// syntect token boundaries (`fn main`) is found; each hit is then clipped to
/// the fragments it covers. Returns `(fragment index, from, to)` triples with
/// fragment-local byte offsets.
#[cfg(test)]
pub(crate) fn line_query_spans(
    line: &Line,
    query: &qmdv_core::search::SearchQuery,
) -> Vec<(usize, usize, usize)> {
    line_query_spans_with_options(line, query, qmdv_core::search::SearchOptions::default())
}

pub(crate) fn line_query_spans_with_options(
    line: &Line,
    query: &qmdv_core::search::SearchQuery,
    options: qmdv_core::search::SearchOptions,
) -> Vec<(usize, usize, usize)> {
    let (line_text, bounds) = concat_line_fragments(line);
    let mut spans = Vec::new();
    let Ok(matches) = qmdv_core::search::find_matches_with_options(&line_text, query, options)
    else {
        return spans;
    };
    for range in matches {
        spans.extend(range_to_fragment_spans(line, &bounds, range));
    }
    spans
}

/// Fill one continuous rectangle for the glyphs whose source bytes intersect
/// `[from, to)`.
///
/// Per-glyph rectangles leave 1px seams at fractional positions (visible as
/// stray vertical lines), so the matched span is merged into one rectangle.
#[allow(clippy::too_many_arguments)]
fn fill_glyph_range(
    canvas: &mut CanvasMut<'_>,
    fragment: &Fragment,
    from: usize,
    to: usize,
    top: f32,
    origin_x: f32,
    height: f32,
    color: Color,
    clip: &Clip,
) {
    if to <= from {
        return;
    }
    let mut left = f32::INFINITY;
    let mut right = f32::NEG_INFINITY;
    for glyph in &fragment.glyphs {
        if glyph.byte < to && glyph.byte_end > from {
            left = left.min(glyph.x as f32);
            right = right.max((glyph.x as f32 + glyph.w).ceil());
        }
    }
    if right > left {
        fill_rect(
            canvas,
            origin_x + left,
            top,
            (right - left).max(1.0),
            height,
            color,
            clip,
        );
    }
}

/// Rasterize a single glyph from the swash cache and blend it into the canvas.
fn draw_glyph(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    glyph: &Glyph,
    view: &Viewport,
    clip: &Clip,
) {
    let x0 = glyph.x + glyph.x_offset + view.origin_x.floor() as i32;
    let y0 = (glyph.y as f32 + view.origin_y - view.scroll_y).floor() as i32;
    draw_cached_glyph(fonts, canvas, glyph.cache_key, x0, y0, glyph.color, clip);
}

/// Rasterize an already-positioned cache key and blend it into the canvas.
///
/// `x` / `y` are the pre-placement glyph origin in device pixels; the swash
/// image's left/top placement is applied here. Shared by document drawing and
/// the tab-bar UI.
pub(crate) fn draw_cached_glyph(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    cache_key: cosmic_text::CacheKey,
    x: i32,
    y: i32,
    color: Color,
    clip: &Clip,
) {
    for_each_glyph_pixel(
        fonts,
        cache_key,
        x,
        y,
        color,
        clip,
        |gx, gy, color, alpha| {
            blend_pixel(canvas, gx, gy, clip, color, alpha);
        },
    );
}

/// Offscreen variant of [`draw_cached_glyph`] for premultiplied RGBA pixmaps.
pub(crate) fn draw_cached_glyph_rgba(
    fonts: &mut Fonts,
    pixmap: &mut Pixmap,
    cache_key: cosmic_text::CacheKey,
    x: i32,
    y: i32,
    color: Color,
    clip: &Clip,
) {
    for_each_glyph_pixel(
        fonts,
        cache_key,
        x,
        y,
        color,
        clip,
        |gx, gy, color, alpha| {
            blend_pixel_rgba(pixmap, gx, gy, clip, color, alpha);
        },
    );
}

/// Walk the rasterized coverage of a glyph, calling `f` per non-zero pixel.
///
/// The raster image is fetched once per glyph and reused for the whole walk.
/// Glyphs whose raster cannot intersect `clip` are skipped before any pixel is
/// visited, and the visited pixel range is clamped to the clip.
fn for_each_glyph_pixel(
    fonts: &mut Fonts,
    cache_key: cosmic_text::CacheKey,
    x: i32,
    y: i32,
    color: Color,
    clip: &Clip,
    mut f: impl FnMut(i32, i32, Color, u8),
) {
    // Account for newly rasterised glyphs while the cache borrow is live, then
    // reuse the same image for drawing. `SwashCache` has no public size
    // accounting.
    let Fonts {
        font_system,
        swash_cache,
        seen_glyphs,
        ..
    } = fonts;
    let Some(image) = swash_cache.get_image(font_system, cache_key).as_ref() else {
        return;
    };
    let new_bytes = if seen_glyphs.insert(cache_key) {
        image.data.len() + 64
    } else {
        0
    };

    let width = image.placement.width as i32;
    let height = image.placement.height as i32;
    let x0 = x + image.placement.left;
    let y0 = y - image.placement.top;
    // Cull whole glyphs outside the clip before touching their pixels.
    let overlaps = width > 0
        && height > 0
        && x0 < clip.x1
        && y0 < clip.y1
        && x0 + width > clip.x0
        && y0 + height > clip.y0;
    if overlaps {
        let ox_start = (clip.x0 - x0).max(0);
        let ox_end = (clip.x1 - x0).min(width);
        let oy_start = (clip.y0 - y0).max(0);
        let oy_end = (clip.y1 - y0).min(height);
        let data = image.data.as_slice();
        match image.content {
            cosmic_text::SwashContent::Mask => {
                for oy in oy_start..oy_end {
                    for ox in ox_start..ox_end {
                        let alpha = data[(oy * width + ox) as usize];
                        if alpha == 0 {
                            continue;
                        }
                        f(x0 + ox, y0 + oy, color, alpha);
                    }
                }
            }
            cosmic_text::SwashContent::Color => {
                for oy in oy_start..oy_end {
                    for ox in ox_start..ox_end {
                        let index = (oy * width + ox) as usize * 4;
                        let r = data[index];
                        let g = data[index + 1];
                        let b = data[index + 2];
                        let a = data[index + 3];
                        if a == 0 {
                            continue;
                        }
                        f(x0 + ox, y0 + oy, Color::rgba(r, g, b, a), 255);
                    }
                }
            }
            cosmic_text::SwashContent::SubpixelMask => {}
        }
    }

    if new_bytes > 0 {
        fonts.note_glyph_bytes(new_bytes);
    }
}

/// Draw decoded image pixels into a line's placement rectangle (nearest-neighbour
/// if the cache entry size differs from the placement, which normally cannot
/// happen because decoding targets the display size).
fn draw_placement_image(
    canvas: &mut CanvasMut<'_>,
    image: &DecodedImage,
    placement: &ImagePlacement,
    line_top: f32,
    view: &Viewport,
    clip: &Clip,
    anim_elapsed_ms: u64,
) {
    let x0 = view.origin_x + placement.x;
    let y0 = line_top + placement.y;
    blit_image_at(
        canvas,
        image,
        anim_elapsed_ms,
        x0,
        y0,
        placement.w,
        placement.h,
        clip,
    );
}

/// Aspect-preserving rectangle that fits `src_w × src_h` into
/// `box_w × box_h` (centred). Degenerate inputs fall back to the box itself.
#[allow(clippy::too_many_arguments)]
fn contain_rect(
    x0: f32,
    y0: f32,
    box_w: f32,
    box_h: f32,
    src_w: f32,
    src_h: f32,
) -> (f32, f32, f32, f32) {
    if !(box_w.is_finite() && box_h.is_finite() && box_w > 0.0 && box_h > 0.0) {
        return (x0, y0, box_w.max(1.0), box_h.max(1.0));
    }
    if !(src_w.is_finite() && src_h.is_finite() && src_w > 0.0 && src_h > 0.0) {
        return (x0, y0, box_w, box_h);
    }
    let scale = (box_w / src_w).min(box_h / src_h);
    if !scale.is_finite() || scale <= 0.0 {
        return (x0, y0, box_w, box_h);
    }
    let w = src_w * scale;
    let h = src_h * scale;
    (x0 + (box_w - w) * 0.5, y0 + (box_h - h) * 0.5, w, h)
}

/// Blit a decoded RGBA raster into a rectangle.
///
/// Downscaling uses bilinear filtering instead of nearest-neighbour so 2x HiDPI
/// KaTeX rasters keep their fraction bars / thin strokes.
pub(crate) fn blit_image(
    canvas: &mut CanvasMut<'_>,
    image: &DecodedImage,
    x0: f32,
    y0: f32,
    width: f32,
    height: f32,
    clip: &Clip,
) {
    blit_image_at(canvas, image, 0, x0, y0, width, height, clip);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn blit_image_at(
    canvas: &mut CanvasMut<'_>,
    image: &DecodedImage,
    anim_elapsed_ms: u64,
    x0: f32,
    y0: f32,
    width: f32,
    height: f32,
    clip: &Clip,
) {
    if image.width() == 0
        || image.height() == 0
        || !(width.is_finite() && height.is_finite())
        || width <= 0.0
        || height <= 0.0
    {
        return;
    }
    let left = (x0.floor() as i32).max(clip.x0);
    let top = (y0.floor() as i32).max(clip.y0);
    let right = ((x0 + width).ceil() as i32).min(clip.x1);
    let bottom = ((y0 + height).ceil() as i32).min(clip.y1);
    if right <= left || bottom <= top {
        return;
    }
    let pixels = image.pixels_at(anim_elapsed_ms);
    let source_width = image.width() as usize;
    let source_height = image.height() as usize;
    let max_u = (source_width - 1) as f32;
    let max_v = (source_height - 1) as f32;
    for py in top..bottom {
        let v = (((py as f32 + 0.5 - y0) / height) * source_height as f32 - 0.5).clamp(0.0, max_v);
        let v0 = v.floor();
        let v1 = (v0 + 1.0).min(max_v);
        let fv = v - v0;
        for px in left..right {
            let u =
                (((px as f32 + 0.5 - x0) / width) * source_width as f32 - 0.5).clamp(0.0, max_u);
            let u0 = u.floor();
            let u1 = (u0 + 1.0).min(max_u);
            let fu = u - u0;
            // Interpolate in premultiplied space so transparent pixels do not
            // bleed their (undefined) RGB into the fringe of downscaled art.
            let sample = |su: usize, sv: usize| -> [f32; 4] {
                let index = (sv * source_width + su) * 4;
                let alpha = f32::from(pixels[index + 3]);
                let scale = alpha / 255.0;
                [
                    f32::from(pixels[index]) * scale,
                    f32::from(pixels[index + 1]) * scale,
                    f32::from(pixels[index + 2]) * scale,
                    alpha,
                ]
            };
            let p00 = sample(u0 as usize, v0 as usize);
            let p10 = sample(u1 as usize, v0 as usize);
            let p01 = sample(u0 as usize, v1 as usize);
            let p11 = sample(u1 as usize, v1 as usize);
            let mut color = [0u8; 4];
            for channel in 0..4 {
                let top_value = p00[channel] * (1.0 - fu) + p10[channel] * fu;
                let bottom_value = p01[channel] * (1.0 - fu) + p11[channel] * fu;
                color[channel] = (top_value * (1.0 - fv) + bottom_value * fv)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
            canvas.blend_premultiplied(px, py, color);
        }
    }
}

/// Integer, half-open clip rectangle (already clamped to the canvas).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clip {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl Clip {
    /// Build a clip rectangle clamped to the surface bounds.
    pub(crate) fn from_rect<S: CanvasSize + ?Sized>(rect: Rect, surface: &S) -> Self {
        let pw = surface.canvas_width() as f32;
        let ph = surface.canvas_height() as f32;
        let x0 = rect.x.floor().max(0.0) as i32;
        let y0 = rect.y.floor().max(0.0) as i32;
        let x1 = (rect.x + rect.width).ceil().min(pw) as i32;
        let y1 = (rect.y + rect.height).ceil().min(ph) as i32;
        Clip {
            x0,
            y0,
            x1: x1.max(x0),
            y1: y1.max(y0),
        }
    }

    /// Whether `(x, y)` lies inside the half-open clip rectangle.
    pub(crate) fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x0 && y >= self.y0 && x < self.x1 && y < self.y1
    }
}

fn clip_for(view: &Viewport, canvas: &CanvasMut<'_>) -> Clip {
    Clip::from_rect(
        view.clip.unwrap_or(Rect::new(
            0.0,
            0.0,
            canvas.width() as f32,
            canvas.height() as f32,
        )),
        canvas,
    )
}

/// Blend a straight-alpha source color into the opaque canvas.
pub(crate) fn blend_pixel(
    canvas: &mut CanvasMut<'_>,
    x: i32,
    y: i32,
    clip: &Clip,
    color: Color,
    coverage: u8,
) {
    if coverage == 0 || color.a == 0 {
        return;
    }
    if x < clip.x0 || y < clip.y0 || x >= clip.x1 || y >= clip.y1 {
        return;
    }
    canvas.blend(x, y, color, coverage);
}

/// Fill a rectangle with a straight-alpha color, alpha-blending it over the
/// existing opaque canvas content.
pub(crate) fn fill_rect(
    canvas: &mut CanvasMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Color,
    clip: &Clip,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let x0 = (x.floor() as i32).max(clip.x0);
    let y0 = (y.floor() as i32).max(clip.y0);
    let x1 = ((x + w).ceil() as i32).min(clip.x1);
    let y1 = ((y + h).ceil() as i32).min(clip.y1);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    // Fully opaque fills are by far the most common case (backgrounds, bars,
    // code panels); a row-wide `fill` lets the compiler vectorise it instead
    // of running the per-pixel blend.
    if color.a == 255 {
        let pixel = color.to_xrgb();
        for yy in y0..y1 {
            let row = canvas.row_mut(yy as u32);
            row[x0 as usize..x1 as usize].fill(pixel);
        }
        return;
    }
    for yy in y0..y1 {
        for xx in x0..x1 {
            blend_pixel(canvas, xx, yy, clip, color, 255);
        }
    }
}

/// Offscreen (premultiplied RGBA) variant of [`blend_pixel`], used by the Pure
/// Rust Mermaid / math fallbacks which rasterize onto transparency.
pub(crate) fn blend_pixel_rgba(
    pixmap: &mut Pixmap,
    x: i32,
    y: i32,
    clip: &Clip,
    color: Color,
    coverage: u8,
) {
    if coverage == 0 || color.a == 0 {
        return;
    }
    if x < clip.x0 || y < clip.y0 || x >= clip.x1 || y >= clip.y1 {
        return;
    }
    let sa = (color.a as u32 * coverage as u32 + 127) / 255;
    if sa == 0 {
        return;
    }
    let inv = 255 - sa;
    let idx = (y as u32 * pixmap.width() + x as u32) as usize * 4;
    let dst = &mut pixmap.data_mut()[idx..idx + 4];
    let sr = color.r as u32 * sa / 255;
    let sg = color.g as u32 * sa / 255;
    let sb = color.b as u32 * sa / 255;
    dst[0] = (sr + dst[0] as u32 * inv / 255) as u8;
    dst[1] = (sg + dst[1] as u32 * inv / 255) as u8;
    dst[2] = (sb + dst[2] as u32 * inv / 255) as u8;
    dst[3] = (sa + dst[3] as u32 * inv / 255) as u8;
}

/// Offscreen (premultiplied RGBA) variant of [`fill_rect`].
pub(crate) fn fill_rect_rgba(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Color,
    clip: &Clip,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let x0 = (x.floor() as i32).max(clip.x0);
    let y0 = (y.floor() as i32).max(clip.y0);
    let x1 = ((x + w).ceil() as i32).min(clip.x1);
    let y1 = ((y + h).ceil() as i32).min(clip.y1);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    if color.a == 255 {
        let pixel = [color.r, color.g, color.b, 255u8];
        let width = pixmap.width() as usize;
        let data = pixmap.data_mut();
        for yy in y0..y1 {
            let row = yy as usize * width;
            let start = (row + x0 as usize) * 4;
            let end = (row + x1 as usize) * 4;
            for chunk in data[start..end].chunks_exact_mut(4) {
                chunk.copy_from_slice(&pixel);
            }
        }
        return;
    }
    for yy in y0..y1 {
        for xx in x0..x1 {
            blend_pixel_rgba(pixmap, xx, yy, clip, color, 255);
        }
    }
}

/// Fill a rounded rectangle (used by inline-code backgrounds). Corners are
/// approximated row by row; the radius is clamped to half the box.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fill_round_rect(
    canvas: &mut CanvasMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: Color,
    clip: &Clip,
) {
    let radius = radius.max(0.0).min(w.abs() * 0.5).min(h.abs() * 0.5);
    if radius <= 0.5 || w <= 0.0 || h <= 0.0 {
        fill_rect(canvas, x, y, w, h, color, clip);
        return;
    }
    let rows = h.ceil().max(1.0) as i32;
    for row in 0..rows {
        let fy = row as f32 + 0.5;
        let dy = if fy < radius {
            radius - fy
        } else if fy > h - radius {
            fy - (h - radius)
        } else {
            0.0
        };
        let inset = if dy > 0.0 {
            radius - (radius * radius - dy * dy).max(0.0).sqrt()
        } else {
            0.0
        };
        let width = (w - inset * 2.0).max(1.0);
        fill_rect(canvas, x + inset, y + row as f32, width, 1.0, color, clip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;

    #[test]
    fn half_alpha_fill_blends_over_background() {
        let mut canvas = Canvas::new(4, 4);
        canvas.fill(Color::rgb(0, 0, 0));
        let clip = Clip::from_rect(Rect::new(0.0, 0.0, 4.0, 4.0), &canvas);
        fill_rect(
            &mut canvas.as_mut(),
            0.0,
            0.0,
            4.0,
            4.0,
            Color::rgba(255, 255, 255, 128),
            &clip,
        );
        let px = canvas.rgba_at(0, 0).expect("pixel");
        // ~50% white over black.
        assert!(px[0] > 120 && px[0] < 136, "unexpected blend {px:?}");
        assert_eq!(px[3], 255);
    }

    #[test]
    fn query_matches_span_syntect_token_boundaries() {
        // `fn` and `main` arrive as separate highlight fragments on one code
        // row; the match must still be found and distributed to both.
        let line = Line {
            y: 0.0,
            height: 20.0,
            x: 0.0,
            block: 0,
            source_row: Some(0),
            logical: 1,
            soft_break: false,
            x_range: None,
            h_region: None,
            fragments: vec![
                Fragment {
                    text: "fn ".to_owned(),
                    byte_range: 0..3,
                    style: Default::default(),
                    link: None,
                    glyphs: Vec::new(),
                    source_span: None,
                },
                Fragment {
                    text: "main() {}".to_owned(),
                    byte_range: 0..9,
                    style: Default::default(),
                    link: None,
                    glyphs: Vec::new(),
                    source_span: None,
                },
            ],
            background: None,
            left_bars: Vec::new(),
            rule: false,
            marker: None,
            decorations: Vec::new(),
            details: None,
            image: None,
            maths: Vec::new(),
            code_copy: None,
        };
        let query = qmdv_core::search::SearchQuery::new("fn main");
        let spans = line_query_spans(&line, &query);
        assert_eq!(
            spans.len(),
            2,
            "cross-token match not distributed: {spans:?}"
        );
        assert_eq!(spans[0], (0, 0, 3));
        assert_eq!(spans[1], (1, 0, 4));
        // No query, no spans.
        assert!(line_query_spans(&line, &qmdv_core::search::SearchQuery::new("")).is_empty());

        // Current match spanning syntect token boundaries is split across both fragments.
        let current = CurrentMatch {
            block: 0,
            line_index: Some(0),
            line: "fn main() {}",
            range: 0..7,
        };
        assert_eq!(
            current_match_spans(&line, &current),
            vec![(0, 0, 3), (1, 0, 4)]
        );

        // Current match strictly inside the second fragment stays local.
        let inner = CurrentMatch {
            block: 0,
            line_index: Some(0),
            line: "fn main() {}",
            range: 3..7,
        };
        assert_eq!(current_match_spans(&line, &inner), vec![(1, 0, 4)]);

        // Wrapped line picks up the overlapping slice of a match across multiple
        // inline-styled fragments, and ignores non-overlapping occurrences.
        let wrapped = Line {
            fragments: vec![
                Fragment {
                    text: "a ".to_owned(),
                    byte_range: 0..2,
                    style: Default::default(),
                    link: None,
                    glyphs: Vec::new(),
                    source_span: None,
                },
                Fragment {
                    text: "b".to_owned(),
                    byte_range: 0..1,
                    style: Default::default(),
                    link: None,
                    glyphs: Vec::new(),
                    source_span: None,
                },
                Fragment {
                    text: " c".to_owned(),
                    byte_range: 0..2,
                    style: Default::default(),
                    link: None,
                    glyphs: Vec::new(),
                    source_span: None,
                },
            ],
            ..line
        };
        let multi = CurrentMatch {
            block: 0,
            line_index: None,
            line: "x a b c y",
            range: 2..7,
        };
        assert_eq!(
            current_match_spans(&wrapped, &multi),
            vec![(0, 0, 2), (1, 0, 1), (2, 0, 2)]
        );
    }

    #[test]
    fn clip_rect_limits_fill() {
        let mut canvas = Canvas::new(4, 4);
        canvas.fill(Color::rgb(0, 0, 0));
        let clip = Clip {
            x0: 1,
            y0: 1,
            x1: 3,
            y1: 3,
        };
        fill_rect(
            &mut canvas.as_mut(),
            0.0,
            0.0,
            4.0,
            4.0,
            Color::rgb(255, 0, 0),
            &clip,
        );
        let px = |x: u32, y: u32| canvas.pixel(x, y).unwrap();
        assert_eq!(px(0, 0), [0, 0, 0]);
        assert_eq!(px(1, 1), [255, 0, 0]);
        assert_eq!(px(3, 3), [0, 0, 0]);
    }
}
