//! Overlay scrollbar geometry, hit testing, dragging math and drawing.
//!
//! The scrollbar has no layout space of its own: it floats over the right edge
//! of the body pane and is only painted while the pointer is near it, while
//! the document is being scrolled, or while it is dragged.

use crate::canvas::CanvasMut;

use crate::draw::{fill_rect, Clip};
use crate::theme::Theme;
use crate::Rect;

/// Width of the scrollbar in logical pixels.
pub const SCROLLBAR_WIDTH: f32 = 10.0;
/// The pointer must come this close to the right edge to reveal the bar.
pub const SCROLLBAR_HOVER_MARGIN: f32 = 14.0;
/// Minimum thumb height so short documents still have a grab target.
pub const SCROLLBAR_MIN_THUMB: f32 = 20.0;

/// What the pointer is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarHit {
    Thumb,
    Track,
}

/// Geometry of the overlay scrollbar for one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarGeometry {
    /// Full-height track (the right 10 px of the body pane).
    pub track: Rect,
    /// Draggable thumb.
    pub thumb: Rect,
    /// Maximum scroll offset (`content_h - viewport_h`).
    pub max_scroll: f32,
    pub content_h: f32,
    pub viewport_h: f32,
}

impl ScrollbarGeometry {
    /// Compute the scrollbar for `rect` (the body pane) or `None` when the
    /// content fits in the viewport / the geometry is degenerate.
    pub fn compute(content_h: f32, viewport_h: f32, scroll_y: f32, rect: Rect) -> Option<Self> {
        Self::compute_with_width(content_h, viewport_h, scroll_y, rect, SCROLLBAR_WIDTH)
    }

    /// Like [`Self::compute`], but with a device-scaled bar width.
    ///
    /// The viewer works in physical pixels, so the app passes
    /// `SCROLLBAR_WIDTH * window_scale`. The minimum thumb height keeps its
    /// logical size by following the same ratio.
    pub fn compute_with_width(
        content_h: f32,
        viewport_h: f32,
        scroll_y: f32,
        rect: Rect,
        width: f32,
    ) -> Option<Self> {
        if !content_h.is_finite()
            || !viewport_h.is_finite()
            || !scroll_y.is_finite()
            || !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.width.is_finite()
            || !rect.height.is_finite()
        {
            return None;
        }
        let width = if width.is_finite() && width > 0.0 {
            width
        } else {
            SCROLLBAR_WIDTH
        };
        if rect.width < width || rect.height <= 1.0 || viewport_h <= 0.0 {
            return None;
        }
        if content_h <= viewport_h {
            return None;
        }
        let max_scroll = content_h - viewport_h;
        let track = Rect::new(rect.x + rect.width - width, rect.y, width, rect.height);
        let ratio = (viewport_h / content_h).clamp(0.0, 1.0);
        let min_thumb = SCROLLBAR_MIN_THUMB * (width / SCROLLBAR_WIDTH).max(0.1);
        let thumb_height = (track.height * ratio).clamp(min_thumb.min(track.height), track.height);
        let travel = (track.height - thumb_height).max(0.0);
        let clamped = scroll_y.clamp(0.0, max_scroll);
        let thumb_y = if travel > 0.0 && max_scroll > 0.0 {
            track.y + travel * (clamped / max_scroll)
        } else {
            track.y
        };
        let thumb = Rect::new(track.x, thumb_y, width, thumb_height);
        Some(Self {
            track,
            thumb,
            max_scroll,
            content_h,
            viewport_h,
        })
    }

    /// Classify a point in window space.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<ScrollbarHit> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        if x < self.track.x || x >= self.track.x + self.track.width {
            return None;
        }
        if y < self.track.y || y >= self.track.y + self.track.height {
            return None;
        }
        if y >= self.thumb.y && y < self.thumb.y + self.thumb.height {
            Some(ScrollbarHit::Thumb)
        } else {
            Some(ScrollbarHit::Track)
        }
    }

    /// Scroll offset that puts the top of the thumb at `thumb_y`.
    pub fn scroll_for_thumb_y(&self, thumb_y: f32) -> f32 {
        let travel = (self.track.height - self.thumb.height).max(0.0);
        if travel <= 0.0 || self.max_scroll <= 0.0 || !thumb_y.is_finite() {
            return 0.0;
        }
        (((thumb_y - self.track.y) / travel) * self.max_scroll).clamp(0.0, self.max_scroll)
    }

    /// Scroll offset while dragging: `grab_offset` is the distance from the
    /// thumb top to the grab point at drag start.
    pub fn scroll_for_grab(&self, grab_offset: f32, pointer_y: f32) -> f32 {
        if !grab_offset.is_finite() || !pointer_y.is_finite() {
            return self.current_scroll();
        }
        self.scroll_for_thumb_y(pointer_y - grab_offset)
    }

    /// Scroll offset represented by the current thumb position.
    fn current_scroll(&self) -> f32 {
        self.scroll_for_thumb_y(self.thumb.y)
    }
}

/// Whether `x` is inside the hover band at the right edge of `rect`.
pub fn in_hover_zone(x: f32, rect: Rect) -> bool {
    in_hover_zone_with_margin(x, rect, SCROLLBAR_HOVER_MARGIN)
}

/// Like [`in_hover_zone`], with a device-scaled hover margin (physical px).
pub fn in_hover_zone_with_margin(x: f32, rect: Rect, margin: f32) -> bool {
    let margin = if margin.is_finite() && margin > 0.0 {
        margin
    } else {
        SCROLLBAR_HOVER_MARGIN
    };
    x.is_finite() && x >= rect.x + rect.width - margin && x <= rect.x + rect.width
}

/// Draw the scrollbar. The track is only drawn while hovered/dragged.
pub fn draw_scrollbar(
    canvas: &mut CanvasMut<'_>,
    geometry: &ScrollbarGeometry,
    hovered: bool,
    dragging: bool,
    theme: &Theme,
) {
    let clip = Clip::from_rect(geometry.track, canvas);
    if hovered || dragging {
        fill_rect(
            canvas,
            geometry.track.x,
            geometry.track.y,
            geometry.track.width,
            geometry.track.height,
            theme.scrollbar_track,
            &clip,
        );
    }
    let thumb_color = if hovered || dragging {
        theme.scrollbar_thumb_hover
    } else {
        theme.scrollbar_thumb
    };
    fill_rect(
        canvas,
        geometry.thumb.x,
        geometry.thumb.y,
        geometry.thumb.width,
        geometry.thumb.height,
        thumb_color,
        &clip,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;
    use crate::theme::Color;

    fn body() -> Rect {
        Rect::new(100.0, 40.0, 400.0, 300.0)
    }

    #[test]
    fn fitting_content_has_no_scrollbar() {
        assert!(ScrollbarGeometry::compute(300.0, 300.0, 0.0, body()).is_none());
        assert!(ScrollbarGeometry::compute(100.0, 300.0, 0.0, body()).is_none());
    }

    #[test]
    fn degenerate_geometry_is_rejected() {
        assert!(ScrollbarGeometry::compute(f32::NAN, 300.0, 0.0, body()).is_none());
        assert!(ScrollbarGeometry::compute(600.0, f32::NAN, 0.0, body()).is_none());
        assert!(ScrollbarGeometry::compute(600.0, 300.0, f32::NAN, body()).is_none());
        assert!(ScrollbarGeometry::compute(600.0, 0.0, 0.0, body()).is_none());
        assert!(
            ScrollbarGeometry::compute(600.0, 300.0, 0.0, Rect::new(0.0, 0.0, 5.0, 300.0))
                .is_none()
        );
        assert!(
            ScrollbarGeometry::compute(600.0, 300.0, 0.0, Rect::new(0.0, 0.0, 400.0, 1.0))
                .is_none()
        );
    }

    #[test]
    fn the_track_sits_on_the_right_edge_and_the_thumb_scales() {
        let geometry = ScrollbarGeometry::compute(900.0, 300.0, 0.0, body()).unwrap();
        assert_eq!(geometry.track.x, 500.0 - SCROLLBAR_WIDTH);
        assert_eq!(geometry.track.width, SCROLLBAR_WIDTH);
        assert_eq!(geometry.track.height, 300.0);
        assert_eq!(geometry.max_scroll, 600.0);
        assert!((geometry.thumb.height - 100.0).abs() < 0.01);
        // At the top the thumb starts at the track top.
        assert!((geometry.thumb.y - geometry.track.y).abs() < 0.01);
        // Very short thumbs keep a usable minimum size.
        let geometry = ScrollbarGeometry::compute(30_000.0, 300.0, 0.0, body()).unwrap();
        assert!(geometry.thumb.height >= SCROLLBAR_MIN_THUMB - 0.01);
        assert!(geometry.thumb.height <= geometry.track.height);
    }

    #[test]
    fn the_thumb_is_clamped_to_the_bottom_at_max_scroll() {
        let geometry = ScrollbarGeometry::compute(900.0, 300.0, 10_000.0, body()).unwrap();
        let bottom = geometry.thumb.y + geometry.thumb.height;
        assert!((bottom - (geometry.track.y + geometry.track.height)).abs() < 0.01);
        // Negative scroll clamps to the top.
        let geometry = ScrollbarGeometry::compute(900.0, 300.0, -50.0, body()).unwrap();
        assert!((geometry.thumb.y - geometry.track.y).abs() < 0.01);
    }

    #[test]
    fn hit_test_distinguishes_thumb_track_and_outside() {
        let geometry = ScrollbarGeometry::compute(900.0, 300.0, 300.0, body()).unwrap();
        let x = geometry.track.x + SCROLLBAR_WIDTH * 0.5;
        let thumb_y = geometry.thumb.y + geometry.thumb.height * 0.5;
        assert_eq!(geometry.hit_test(x, thumb_y), Some(ScrollbarHit::Thumb));
        // Above the thumb is the track.
        assert_eq!(
            geometry.hit_test(x, geometry.track.y + 1.0),
            Some(ScrollbarHit::Track)
        );
        assert_eq!(geometry.hit_test(geometry.track.x - 1.0, thumb_y), None);
        assert_eq!(geometry.hit_test(x, geometry.track.y - 1.0), None);
        assert_eq!(geometry.hit_test(x, 1000.0), None);
        assert_eq!(geometry.hit_test(f32::NAN, thumb_y), None);
    }

    #[test]
    fn thumb_positions_convert_back_to_scroll_offsets() {
        let geometry = ScrollbarGeometry::compute(900.0, 300.0, 0.0, body()).unwrap();
        let travel = geometry.track.height - geometry.thumb.height;
        assert_eq!(geometry.scroll_for_thumb_y(geometry.track.y), 0.0);
        let bottom = geometry.scroll_for_thumb_y(geometry.track.y + travel);
        assert!((bottom - geometry.max_scroll).abs() < 0.01);
        let middle = geometry.scroll_for_thumb_y(geometry.track.y + travel * 0.5);
        assert!((middle - geometry.max_scroll * 0.5).abs() < 0.01);
        // Out-of-range values clamp instead of overshooting.
        assert_eq!(geometry.scroll_for_thumb_y(-1000.0), 0.0);
        let overshoot = geometry.scroll_for_thumb_y(10_000.0);
        assert!((overshoot - geometry.max_scroll).abs() < 0.01);
    }

    #[test]
    fn dragging_keeps_the_grabbed_point_under_the_pointer() {
        let geometry = ScrollbarGeometry::compute(900.0, 300.0, 0.0, body()).unwrap();
        // Grab the middle of the thumb and move down by 60 px.
        let grab = geometry.thumb.height * 0.5;
        let start = geometry.thumb.y + grab;
        let moved = geometry.scroll_for_grab(grab, start + 60.0);
        let travel = geometry.track.height - geometry.thumb.height;
        let expected = (60.0 / travel) * geometry.max_scroll;
        assert!((moved - expected).abs() < 0.01);
        // Beyond the ends the scroll clamps to [0, max].
        assert_eq!(geometry.scroll_for_grab(grab, -10_000.0), 0.0);
        let max = geometry.scroll_for_grab(grab, 10_000.0);
        assert!((max - geometry.max_scroll).abs() < 0.01);
    }

    #[test]
    fn hover_zone_covers_the_right_edge_only() {
        let rect = body();
        assert!(in_hover_zone(rect.x + rect.width - 1.0, rect));
        assert!(in_hover_zone(rect.x + rect.width, rect));
        assert!(!in_hover_zone(
            rect.x + rect.width - SCROLLBAR_HOVER_MARGIN - 1.0,
            rect
        ));
        assert!(!in_hover_zone(f32::NAN, rect));
    }

    #[test]
    fn scaled_bar_width_and_hover_margin_follow_the_dpi() {
        let geometry =
            ScrollbarGeometry::compute_with_width(900.0, 300.0, 0.0, body(), SCROLLBAR_WIDTH * 2.0)
                .unwrap();
        assert_eq!(geometry.track.width, SCROLLBAR_WIDTH * 2.0);
        assert_eq!(geometry.track.x, 500.0 - SCROLLBAR_WIDTH * 2.0);
        assert_eq!(geometry.thumb.width, SCROLLBAR_WIDTH * 2.0);
        // The minimum thumb keeps its logical size at 2× DPI.
        let short = ScrollbarGeometry::compute_with_width(
            30_000.0,
            300.0,
            0.0,
            body(),
            SCROLLBAR_WIDTH * 2.0,
        )
        .unwrap();
        assert!(short.thumb.height >= SCROLLBAR_MIN_THUMB * 2.0 - 0.01);

        let rect = body();
        assert!(in_hover_zone_with_margin(
            rect.x + rect.width - 1.0,
            rect,
            SCROLLBAR_HOVER_MARGIN * 2.0
        ));
        assert!(!in_hover_zone_with_margin(
            rect.x + rect.width - SCROLLBAR_HOVER_MARGIN * 2.0 - 1.0,
            rect,
            SCROLLBAR_HOVER_MARGIN * 2.0
        ));
    }

    #[test]
    fn drawing_paints_the_thumb_and_track() {
        let theme = Theme::light();
        let geometry =
            ScrollbarGeometry::compute(900.0, 100.0, 0.0, Rect::new(0.0, 0.0, 80.0, 100.0))
                .unwrap();
        let mut canvas = Canvas::new(80, 100);
        canvas.fill(Color::rgb(0, 0, 0));
        draw_scrollbar(&mut canvas.as_mut(), &geometry, true, false, &theme);
        let thumb = canvas
            .pixel(geometry.thumb.x as u32 + 2, geometry.thumb.y as u32)
            .expect("thumb pixel");
        assert_ne!(thumb, [0, 0, 0], "the thumb must be painted");
        // The track is painted while hovered, outside the thumb.
        let track_y = (geometry.track.y + geometry.track.height - 3.0) as u32;
        let track = canvas
            .pixel(geometry.track.x as u32 + 2, track_y)
            .expect("track pixel");
        assert_ne!(track, [0, 0, 0]);

        // Hidden track when not hovered: only the thumb is painted.
        let mut hidden = Canvas::new(80, 100);
        hidden.fill(Color::rgb(0, 0, 0));
        draw_scrollbar(&mut hidden.as_mut(), &geometry, false, false, &theme);
        assert_eq!(
            hidden
                .pixel(geometry.track.x as u32 + 2, track_y)
                .expect("track pixel"),
            [0, 0, 0]
        );
        assert_ne!(
            hidden
                .pixel(geometry.thumb.x as u32 + 2, geometry.thumb.y as u32)
                .expect("thumb pixel"),
            [0, 0, 0]
        );
    }
}
