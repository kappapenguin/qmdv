//! Browser-style middle-click autoscroll indicator.
//!
//! While an autoscroll session is active the app paints a small translucent
//! disc at the anchor (the point where the middle button went down) with an
//! up/down arrow pair and a centre dot. Everything here is pure geometry plus
//! tiny-skia-free blending so it can be unit tested headlessly.

use crate::canvas::CanvasMut;

use crate::draw::{blend_pixel, Clip};
use crate::theme::{Color, Theme};
use crate::Rect;

/// Radius of the indicator disc in physical pixels.
pub const AUTOSCROLL_INDICATOR_RADIUS: f32 = 18.0;

/// Bounding box `(x, y, w, h)` of the indicator disc.
///
/// Pure geometry: non-finite centers collapse to an empty box so the result can
/// always be fed to the rasterizer. Coordinates may be negative; the drawing
/// clip trims them at the window edge. A non-finite radius falls back to
/// [`AUTOSCROLL_INDICATOR_RADIUS`].
pub fn indicator_circle(cx: f32, cy: f32, radius: f32) -> (f32, f32, f32, f32) {
    if !cx.is_finite() || !cy.is_finite() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let r = if radius.is_finite() {
        radius.abs().clamp(0.5, 512.0)
    } else {
        AUTOSCROLL_INDICATOR_RADIUS
    };
    (cx - r, cy - r, r * 2.0, r * 2.0)
}

/// Vertices of the two scroll-direction arrows, `[up, down]`.
///
/// The arrows sit inside the disc, above and below the centre dot. Each entry
/// is `[(apex), (left base), (right base)]`. Non-finite input yields zeroed
/// vertices (degenerate triangles paint nothing).
pub fn triangle_vertices(cx: f32, cy: f32, radius: f32) -> [[(f32, f32); 3]; 2] {
    if !cx.is_finite() || !cy.is_finite() {
        return [[(0.0, 0.0); 3]; 2];
    }
    let r = if radius.is_finite() {
        radius.abs().clamp(1.0, 512.0)
    } else {
        AUTOSCROLL_INDICATOR_RADIUS
    };
    let inset = r * 0.62;
    let base = r * 0.30;
    let half = (r * 0.24).max(1.5);
    let up = [
        (cx, cy - inset),
        (cx - half, cy - inset + base),
        (cx + half, cy - inset + base),
    ];
    let down = [
        (cx, cy + inset),
        (cx - half, cy + inset - base),
        (cx + half, cy + inset - base),
    ];
    [up, down]
}

/// Clip a bounding box to a `width`×`height` surface.
///
/// Returns `None` when the box is empty or falls completely outside. Used by
/// tests to assert that indicators near (or past) an edge are clamped instead
/// of producing negative sizes.
pub fn clamp_indicator_rect(
    bounds: (f32, f32, f32, f32),
    width: f32,
    height: f32,
) -> Option<(f32, f32, f32, f32)> {
    let (x, y, w, h) = bounds;
    if !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
        || w <= 0.0
        || h <= 0.0
        || !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
    {
        return None;
    }
    let x0 = x.max(0.0);
    let y0 = y.max(0.0);
    let x1 = (x + w).min(width);
    let y1 = (y + h).min(height);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((x0, y0, x1 - x0, y1 - y0))
}

/// Draw the autoscroll indicator centred on `(cx, cy)` (window physical px).
pub fn draw_autoscroll_indicator(
    canvas: &mut CanvasMut<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    theme: &Theme,
) {
    draw_autoscroll_indicator_in(
        canvas,
        cx,
        cy,
        radius,
        theme,
        Rect::new(0.0, 0.0, canvas.width() as f32, canvas.height() as f32),
    );
}

/// Draw the indicator clipped to `clip` (window physical px).
///
/// The app passes the document `content_rect` so the disc cannot spill over
/// the tab bar or the sidebar. The clip is intersected with the canvas.
pub fn draw_autoscroll_indicator_in(
    canvas: &mut CanvasMut<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    theme: &Theme,
    clip: Rect,
) {
    if !cx.is_finite() || !cy.is_finite() {
        return;
    }
    let r = if radius.is_finite() {
        radius.abs().clamp(2.0, 512.0)
    } else {
        AUTOSCROLL_INDICATOR_RADIUS
    };
    let accent = theme.link;
    let clip = Clip::from_rect(clip, canvas);

    // Translucent accent disc with a slightly stronger rim.
    draw_disc(
        canvas,
        cx,
        cy,
        r,
        Color::rgba(accent.r, accent.g, accent.b, 0x73),
        &clip,
    );
    draw_ring(
        canvas,
        cx,
        cy,
        r,
        Color::rgba(accent.r, accent.g, accent.b, 0xE0),
        &clip,
    );

    // Direction arrows and the centre dot use the theme text color: black on
    // the light theme, white on the dark theme, visible on the accent disc.
    for triangle in triangle_vertices(cx, cy, r) {
        fill_triangle(canvas, &triangle, theme.text, &clip);
    }
    let dot = (r * 0.14).clamp(1.5, 6.0);
    draw_disc(canvas, cx, cy, dot, theme.text, &clip);
}

/// Rasterise a filled circle with a 1 px anti-aliased edge.
fn draw_disc(canvas: &mut CanvasMut<'_>, cx: f32, cy: f32, r: f32, color: Color, clip: &Clip) {
    let (bx, by, bw, bh) = indicator_circle(cx, cy, r);
    let x0 = bx.floor() as i32;
    let y0 = by.floor() as i32;
    let x1 = (bx + bw).ceil() as i32;
    let y1 = (by + bh).ceil() as i32;
    for y in y0..y1 {
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let distance = (dx * dx + dy * dy).sqrt();
            let coverage = (r - distance + 0.5).clamp(0.0, 1.0);
            blend_coverage(canvas, x, y, clip, color, coverage);
        }
    }
}

/// Rasterise a 2 px ring along the disc edge.
fn draw_ring(canvas: &mut CanvasMut<'_>, cx: f32, cy: f32, r: f32, color: Color, clip: &Clip) {
    let (bx, by, bw, bh) = indicator_circle(cx, cy, r);
    let inner = (r - 1.8).max(0.0);
    let x0 = bx.floor() as i32;
    let y0 = by.floor() as i32;
    let x1 = (bx + bw).ceil() as i32;
    let y1 = (by + bh).ceil() as i32;
    for y in y0..y1 {
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let distance = (dx * dx + dy * dy).sqrt();
            let coverage = (r - distance + 0.5)
                .min(distance - inner + 0.5)
                .clamp(0.0, 1.0);
            blend_coverage(canvas, x, y, clip, color, coverage);
        }
    }
}

fn blend_coverage(canvas: &mut CanvasMut<'_>, x: i32, y: i32, clip: &Clip, color: Color, cov: f32) {
    if cov <= 0.0 {
        return;
    }
    let mask = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
    blend_pixel(canvas, x, y, clip, color, mask);
}

/// Fill a triangle using 2×2 supersampling for smooth edges.
fn fill_triangle(
    canvas: &mut CanvasMut<'_>,
    triangle: &[(f32, f32); 3],
    color: Color,
    clip: &Clip,
) {
    let min_x = triangle.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
    let min_y = triangle.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
    let max_x = triangle
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max);
    let max_y = triangle
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max);
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return;
    }
    let samples = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)];
    for y in min_y.floor() as i32..=max_y.ceil() as i32 {
        for x in min_x.floor() as i32..=max_x.ceil() as i32 {
            let mut hits = 0u32;
            for (sx, sy) in samples {
                if point_in_triangle(x as f32 + sx, y as f32 + sy, triangle) {
                    hits += 1;
                }
            }
            if hits > 0 {
                let coverage = hits as f32 / samples.len() as f32;
                blend_coverage(canvas, x, y, clip, color, coverage);
            }
        }
    }
}

fn point_in_triangle(px: f32, py: f32, triangle: &[(f32, f32); 3]) -> bool {
    let d1 = edge(px, py, triangle[0], triangle[1]);
    let d2 = edge(px, py, triangle[1], triangle[2]);
    let d3 = edge(px, py, triangle[2], triangle[0]);
    let has_negative = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_positive = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_negative && has_positive)
}

fn edge(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    (px - a.0) * (b.1 - a.1) - (py - a.1) * (b.0 - a.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;
    use crate::theme::Color;

    fn painted(canvas: &Canvas, x: u32, y: u32) -> bool {
        canvas.pixel(x, y) != Some([0, 0, 0])
    }

    #[test]
    fn indicator_circle_returns_a_finite_bounding_box() {
        assert_eq!(
            indicator_circle(100.0, 50.0, 18.0),
            (82.0, 32.0, 36.0, 36.0)
        );
        // Off-screen / negative anchors keep finite (possibly negative) coords.
        let (x, y, w, h) = indicator_circle(-10.0, 5.0, 18.0);
        assert_eq!((x, y, w, h), (-28.0, -13.0, 36.0, 36.0));
        assert!(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite());
        // Non-finite input collapses instead of producing NaN.
        assert_eq!(indicator_circle(f32::NAN, 5.0, 18.0), (0.0, 0.0, 0.0, 0.0));
        assert_eq!(
            indicator_circle(5.0, f32::INFINITY, 18.0),
            (0.0, 0.0, 0.0, 0.0)
        );
        // A non-finite radius uses the default radius and stays finite.
        let (_, _, w, h) = indicator_circle(10.0, 10.0, f32::NAN);
        assert_eq!(w, AUTOSCROLL_INDICATOR_RADIUS * 2.0);
        assert_eq!(h, AUTOSCROLL_INDICATOR_RADIUS * 2.0);
    }

    #[test]
    fn clamp_indicator_rect_trims_at_the_window_edges() {
        let bounds = indicator_circle(2.0, 2.0, 18.0); // (-16, -16, 36, 36)
        assert_eq!(
            clamp_indicator_rect(bounds, 100.0, 100.0),
            Some((0.0, 0.0, 20.0, 20.0))
        );
        let bounds = indicator_circle(98.0, 98.0, 18.0);
        assert_eq!(
            clamp_indicator_rect(bounds, 100.0, 100.0),
            Some((80.0, 80.0, 20.0, 20.0))
        );
        // Completely outside / degenerate boxes yield None.
        assert_eq!(
            clamp_indicator_rect(indicator_circle(-100.0, 5.0, 18.0), 100.0, 100.0),
            None
        );
        assert_eq!(
            clamp_indicator_rect((0.0, 0.0, f32::NAN, 1.0), 10.0, 10.0),
            None
        );
        assert_eq!(clamp_indicator_rect((0.0, 0.0, 4.0, 4.0), 0.0, 10.0), None);
    }

    #[test]
    fn arrows_point_up_and_down_without_nan() {
        let [up, down] = triangle_vertices(50.0, 50.0, 18.0);
        for point in up.iter().chain(down.iter()) {
            assert!(point.0.is_finite() && point.1.is_finite());
        }
        // The apex of each arrow is the farthest from the centre vertically.
        assert!(up[0].1 < up[1].1 && up[0].1 < up[2].1);
        assert!(down[0].1 > down[1].1 && down[0].1 > down[2].1);
        // Left/right bases straddle the centre horizontally.
        assert!(up[1].0 < 50.0 && up[2].0 > 50.0);
        assert!(down[1].0 < 50.0 && down[2].0 > 50.0);
        // Non-finite input degenerates safely.
        let [up, down] = triangle_vertices(f32::NAN, 0.0, 18.0);
        assert_eq!(up, [(0.0, 0.0); 3]);
        assert_eq!(down, [(0.0, 0.0); 3]);
    }

    #[test]
    fn drawing_paints_the_indicator_for_both_themes() {
        for theme in [Theme::light(), Theme::dark()] {
            let mut canvas = Canvas::new(80, 80);
            canvas.fill(Color::rgb(0, 0, 0));
            draw_autoscroll_indicator(&mut canvas.as_mut(), 40.0, 40.0, 18.0, &theme);
            // Disc rim left of the centre, the centre dot, and both arrows.
            assert!(painted(&canvas, 22, 40), "rim must be painted");
            assert!(painted(&canvas, 40, 40), "centre dot must be painted");
            assert!(painted(&canvas, 40, 30), "up arrow must be painted");
            assert!(painted(&canvas, 40, 50), "down arrow must be painted");
            // The corner stays untouched.
            assert!(!painted(&canvas, 0, 0));
        }
    }

    #[test]
    fn drawing_clamps_at_edges_and_ignores_nan() {
        let theme = Theme::light();
        let mut canvas = Canvas::new(20, 20);
        canvas.fill(Color::rgb(0, 0, 0));
        // Partially off-screen anchor: clips instead of panicking.
        draw_autoscroll_indicator(&mut canvas.as_mut(), 0.0, 0.0, 18.0, &theme);
        assert!(painted(&canvas, 0, 0));
        // Fully off-screen and non-finite anchors are no-ops.
        let before = canvas.pixels().to_vec();
        draw_autoscroll_indicator(&mut canvas.as_mut(), -1000.0, -1000.0, 18.0, &theme);
        draw_autoscroll_indicator(&mut canvas.as_mut(), f32::NAN, 5.0, 18.0, &theme);
        draw_autoscroll_indicator(&mut canvas.as_mut(), 5.0, f32::INFINITY, 18.0, &theme);
        assert_eq!(canvas.pixels(), before.as_slice());
    }

    #[test]
    fn drawing_respects_an_explicit_content_clip() {
        let theme = Theme::light();
        let mut canvas = Canvas::new(80, 80);
        canvas.fill(Color::rgb(0, 0, 0));
        // Only the left half of the surface is the document body.
        draw_autoscroll_indicator_in(
            &mut canvas.as_mut(),
            40.0,
            40.0,
            18.0,
            &theme,
            Rect::new(0.0, 0.0, 40.0, 80.0),
        );
        assert!(painted(&canvas, 22, 40), "inside the clip is painted");
        assert!(
            !painted(&canvas, 50, 40),
            "the right half (tab bar / sidebar area) stays untouched"
        );
    }

    #[test]
    fn negative_clip_coordinates_keep_the_right_edge() {
        let theme = Theme::light();
        let mut canvas = Canvas::new(80, 80);
        canvas.fill(Color::rgb(0, 0, 0));
        // The clip starts left of the surface, but its right edge is still
        // x=40: clamping the origin must shrink the width, not shift the edge.
        draw_autoscroll_indicator_in(
            &mut canvas.as_mut(),
            40.0,
            40.0,
            18.0,
            &theme,
            Rect::new(-20.0, 0.0, 60.0, 80.0),
        );
        assert!(painted(&canvas, 35, 40), "inside the clip is painted");
        assert!(
            !painted(&canvas, 50, 40),
            "content right of x=40 stays untouched"
        );
    }
}
