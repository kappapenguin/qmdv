//! Floating tooltip geometry and drawing (toolbar / button hints).
//!
//! Tooltips are plain text boxes placed below (or above) an anchor rectangle,
//! horizontally centred on it and clamped to the window. Geometry is computed
//! without fonts so it can be unit-tested headlessly.

use crate::canvas::CanvasMut;

use crate::draw::{fill_rect, Clip};
use crate::fonts::Fonts;
use crate::theme::Theme;
use crate::ui::{draw_text, estimate_text_width};
use crate::Rect;

/// Metrics of a tooltip. Colors come from [`Theme`] at draw time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TooltipStyle {
    pub font_size: f32,
    pub padding_x: f32,
    pub padding_y: f32,
    /// Distance between the anchor and the tooltip box.
    pub gap: f32,
    /// Uniform scale derived from the theme's base font size.
    pub scale: f32,
}

impl Default for TooltipStyle {
    fn default() -> Self {
        Self {
            font_size: 12.5,
            padding_x: 8.0,
            padding_y: 4.0,
            gap: 6.0,
            scale: 1.0,
        }
    }
}

impl TooltipStyle {
    /// Scale the fixed metrics with the theme's base font size (zoom × DPI).
    pub fn from_theme(theme: &Theme) -> Self {
        let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
        let base = Self::default();
        Self {
            font_size: base.font_size * scale,
            padding_x: base.padding_x * scale,
            padding_y: base.padding_y * scale,
            gap: base.gap * scale,
            scale,
        }
    }
}

/// A laid-out tooltip box (device logical pixels).
#[derive(Debug, Clone, PartialEq)]
pub struct Tooltip {
    pub rect: Rect,
    pub text: String,
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Compute a tooltip box anchored to `anchor`.
///
/// The box is preferred just below the anchor, flips above when it would
/// exceed the window bottom, is horizontally centred (then clamped to the
/// window) and is kept at least 2px from the window edges. Non-finite input is
/// replaced with sane defaults rather than producing NaNs.
pub fn compute(
    anchor: Rect,
    text: &str,
    window_w: f32,
    window_h: f32,
    style: TooltipStyle,
) -> Tooltip {
    let font_size = finite_or(style.font_size, TooltipStyle::default().font_size).max(1.0);
    let padding_x = finite_or(style.padding_x, TooltipStyle::default().padding_x).max(0.0);
    let padding_y = finite_or(style.padding_y, TooltipStyle::default().padding_y).max(0.0);
    let gap = finite_or(style.gap, TooltipStyle::default().gap).max(0.0);

    let width = estimate_text_width(text, font_size) + padding_x * 2.0;
    let height = font_size * 1.3 + padding_y * 2.0;

    let window_w = if window_w.is_finite() && window_w > 0.0 {
        window_w
    } else {
        width + 4.0
    };
    let window_h = if window_h.is_finite() && window_h > 0.0 {
        window_h
    } else {
        height + 4.0
    };

    let anchor_x = finite_or(anchor.x, 0.0);
    let anchor_y = finite_or(anchor.y, 0.0);
    let anchor_w = finite_or(anchor.width, 0.0).max(0.0);
    let anchor_h = finite_or(anchor.height, 0.0).max(0.0);

    let mut y = anchor_y + anchor_h + gap;
    if y + height > window_h {
        y = anchor_y - height - gap;
    }
    let y = if y.is_finite() { y.max(2.0) } else { 2.0 };

    let centered = anchor_x + (anchor_w - width) * 0.5;
    let max_x = (window_w - width - 2.0).max(2.0);
    let x = if centered.is_finite() {
        centered.clamp(2.0, max_x)
    } else {
        2.0
    };

    Tooltip {
        rect: Rect::new(x, y, width, height),
        text: text.to_owned(),
    }
}

/// Draw a tooltip box and its text.
pub fn draw_tooltip(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    tooltip: &Tooltip,
    theme: &Theme,
    style: TooltipStyle,
) {
    let rect = tooltip.rect;
    if !rect.width.is_finite()
        || !rect.height.is_finite()
        || rect.width <= 0.0
        || rect.height <= 0.0
    {
        return;
    }
    if !rect.x.is_finite() || !rect.y.is_finite() {
        return;
    }
    let clip = Clip::from_rect(rect, canvas);

    fill_rect(
        canvas,
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        theme.menu_bg,
        &clip,
    );
    // 1px outline (top / bottom / left / right).
    let border = theme.menu_border;
    fill_rect(canvas, rect.x, rect.y, rect.width, 1.0, border, &clip);
    fill_rect(
        canvas,
        rect.x,
        rect.y + rect.height - 1.0,
        rect.width,
        1.0,
        border,
        &clip,
    );
    fill_rect(canvas, rect.x, rect.y, 1.0, rect.height, border, &clip);
    fill_rect(
        canvas,
        rect.x + rect.width - 1.0,
        rect.y,
        1.0,
        rect.height,
        border,
        &clip,
    );

    let font_size = finite_or(style.font_size, TooltipStyle::default().font_size).max(1.0);
    let text_height = (font_size * 1.3).max(1.0);
    let text_y = rect.y + (rect.height - text_height) * 0.5;
    draw_text(
        fonts,
        canvas,
        crate::ui::UiText {
            text: &tooltip.text,
            x: rect.x + style.padding_x.max(0.0),
            y: text_y,
            font_size,
            color: theme.menu_text,
            clip: Rect::new(
                rect.x + 1.0,
                rect.y + 1.0,
                (rect.width - 2.0).max(1.0),
                (rect.height - 2.0).max(1.0),
            ),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;

    fn fonts() -> Option<Fonts> {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        (!fonts.db().is_empty()).then_some(fonts)
    }

    #[test]
    fn style_scales_with_the_theme() {
        let mut theme = Theme::light();
        let normal = TooltipStyle::from_theme(&theme);
        theme.base_font_size *= 2.0;
        let zoomed = TooltipStyle::from_theme(&theme);
        assert!(zoomed.font_size > normal.font_size);
        assert!(zoomed.padding_x > normal.padding_x);
        assert!((zoomed.scale - 2.0).abs() < 0.01);
    }

    #[test]
    fn tooltip_prefers_below_the_anchor() {
        let style = TooltipStyle::default();
        let anchor = Rect::new(100.0, 50.0, 40.0, 20.0);
        let tooltip = compute(anchor, "hello", 400.0, 300.0, style);
        assert!((tooltip.rect.y - (50.0 + 20.0 + style.gap)).abs() < 0.01);
        // Horizontally centred on the anchor.
        let centered = 100.0 + (40.0 - tooltip.rect.width) * 0.5;
        assert!((tooltip.rect.x - centered.max(2.0)).abs() < 0.01);
    }

    #[test]
    fn tooltip_flips_above_near_the_bottom() {
        let style = TooltipStyle::default();
        let anchor = Rect::new(100.0, 280.0, 40.0, 15.0);
        let tooltip = compute(anchor, "hello", 400.0, 300.0, style);
        assert!(
            tooltip.rect.y + tooltip.rect.height < anchor.y,
            "tooltip should be above the anchor: {tooltip:?}"
        );
        assert!(tooltip.rect.y >= 2.0);
    }

    #[test]
    fn tooltip_clamps_horizontally_to_the_window() {
        let style = TooltipStyle::default();
        // Anchor at the left edge: centring would go negative.
        let left = compute(Rect::new(0.0, 10.0, 10.0, 20.0), "abc", 200.0, 200.0, style);
        assert!(left.rect.x >= 2.0);
        // Anchor near the right edge: clamp so the box stays inside.
        let right = compute(
            Rect::new(195.0, 10.0, 10.0, 20.0),
            "a long tooltip text",
            200.0,
            200.0,
            style,
        );
        assert!(right.rect.x + right.rect.width <= 200.0 - 2.0 + 0.01);
    }

    #[test]
    fn non_finite_input_is_handled() {
        let style = TooltipStyle::default();
        let tooltip = compute(
            Rect::new(f32::NAN, f32::NAN, f32::NAN, f32::NAN),
            "x",
            f32::NAN,
            f32::NAN,
            style,
        );
        assert!(tooltip.rect.x.is_finite() && tooltip.rect.y.is_finite());
        assert!(tooltip.rect.width.is_finite() && tooltip.rect.height.is_finite());
    }

    #[test]
    fn drawing_paints_the_box_and_text() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let style = TooltipStyle::default();
        let tooltip = compute(
            Rect::new(20.0, 20.0, 40.0, 20.0),
            "コピー",
            200.0,
            120.0,
            style,
        );
        let mut canvas = Canvas::new(200, 120);
        canvas.fill(theme.background);
        draw_tooltip(&mut fonts, &mut canvas.as_mut(), &tooltip, &theme, style);
        let painted = canvas
            .pixels()
            .iter()
            .filter(|&&pixel| {
                let [r, g, b] = [
                    ((pixel >> 16) & 0xff) as u8,
                    ((pixel >> 8) & 0xff) as u8,
                    (pixel & 0xff) as u8,
                ];
                r != theme.background.r || g != theme.background.g || b != theme.background.b
            })
            .count();
        assert!(painted > 0, "tooltip drew nothing");
    }
}
