//! Floating current-chapter pill drawn over the document body.
//!
//! Android shows the current chapter in a small badge pinned to the top of the
//! WebView. This is the desktop equivalent: a translucent rounded pill at the
//! top-left of the content area, drawn above the text but below the window
//! chrome (the caller clips it to the body rectangle).

use crate::Rect;
use crate::canvas::CanvasMut;
use crate::draw::{Clip, fill_round_rect};
use crate::fonts::Fonts;
use crate::theme::{Color, Theme};
use crate::ui::{UiText, draw_text, estimate_text_width};

/// Metrics of the chapter pill. Colors come from [`Theme`] at draw time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChapterBadgeStyle {
    pub font_size: f32,
    pub padding_x: f32,
    pub padding_y: f32,
    pub radius: f32,
    /// Longest pill width, including padding.
    pub max_width: f32,
    pub top_margin: f32,
    pub left_margin: f32,
}

impl ChapterBadgeStyle {
    /// Scale with the document font size so the pill follows zoom / DPI.
    pub fn from_theme(theme: &Theme) -> Self {
        let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
        Self {
            font_size: 12.0 * scale,
            padding_x: 10.0 * scale,
            padding_y: 5.0 * scale,
            radius: 11.0 * scale,
            max_width: 420.0 * scale,
            top_margin: 10.0 * scale,
            left_margin: 16.0 * scale,
        }
    }
}

/// Draw the current-chapter pill at the top-left of `area`.
///
/// `area` is the document body rectangle in device logical pixels. Returns the
/// drawn pill rectangle (useful for tests and future hit-testing), or `None`
/// when there is nothing to draw.
pub fn draw_chapter_badge(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    area: Rect,
    text: &str,
    theme: &Theme,
    style: ChapterBadgeStyle,
) -> Option<Rect> {
    let text = text.trim();
    if text.is_empty() || area.width <= 0.0 || area.height <= 0.0 || !style.font_size.is_finite() {
        return None;
    }
    let available = (area.width - style.left_margin * 2.0).max(1.0);
    let max_pill = style.max_width.min(available);
    let accent_w = (3.0 * (style.font_size / 12.0)).max(2.0);
    // Keep the accent bar inside the rounded end: at `y + padding_y` the pill
    // edge is inset by `radius - sqrt(radius² - (radius - padding_y)²)`.
    let accent_inset = (style.padding_x * 0.5).max(2.0);
    let gap_after_accent = (style.padding_x * 0.35).max(2.0);
    let left_inset = accent_inset + accent_w + gap_after_accent;
    let title = fit_title(
        text,
        (max_pill - left_inset - style.padding_x).max(1.0),
        style.font_size,
    );
    if title.is_empty() {
        return None;
    }
    let text_w = estimate_text_width(&title, style.font_size);
    let width = (text_w + left_inset + style.padding_x).min(max_pill);
    let height = style.font_size * 1.3 + style.padding_y * 2.0;
    let x = area.x + style.left_margin;
    let y = area.y + style.top_margin;
    let rect = Rect::new(x, y, width, height);
    let clip = Clip::from_rect(area, canvas);

    // Near-opaque background with a 1px outline keeps the pill readable over
    // headings and code blocks.
    let border = theme.toolbar_border;
    let bg = Color::rgba(
        theme.background.r,
        theme.background.g,
        theme.background.b,
        238,
    );
    fill_round_rect(canvas, x, y, width, height, style.radius, border, &clip);
    fill_round_rect(
        canvas,
        x + 1.0,
        y + 1.0,
        (width - 2.0).max(1.0),
        (height - 2.0).max(1.0),
        (style.radius - 1.0).max(0.0),
        bg,
        &clip,
    );
    // Accent bar on the left (mirrors the Android `.qmdv-chapter::before`).
    let accent_x = x + accent_inset;
    let accent_h = (height - style.padding_y * 2.0).max(1.0);
    fill_round_rect(
        canvas,
        accent_x,
        y + style.padding_y,
        accent_w,
        accent_h,
        accent_w * 0.5,
        theme.link,
        &clip,
    );

    let text_x = accent_x + accent_w + gap_after_accent;
    let clip_x0 = text_x.max(area.x);
    let clip_y0 = (y + 1.0).max(area.y);
    let clip_x1 = (x + width - style.padding_x).min(area.x + area.width);
    let clip_y1 = (y + height - 1.0).min(area.y + area.height);
    let text_clip = Rect::new(
        clip_x0,
        clip_y0,
        (clip_x1 - clip_x0).max(0.0),
        (clip_y1 - clip_y0).max(0.0),
    );
    draw_text(
        fonts,
        canvas,
        UiText {
            text: &title,
            x: text_x,
            y: y + style.padding_y,
            font_size: style.font_size,
            color: theme.heading,
            clip: text_clip,
        },
    );
    Some(rect)
}

/// Truncate `text` to roughly `max_px`, appending an ellipsis when cut.
fn fit_title(text: &str, max_px: f32, font_size: f32) -> String {
    if estimate_text_width(text, font_size) <= max_px {
        return text.to_owned();
    }
    let ellipsis = '\u{2026}';
    let ellipsis_w = font_size;
    let mut out = String::new();
    let mut width = 0.0;
    for ch in text.chars() {
        let w = if ch.is_ascii() { 0.56 } else { 1.0 } * font_size;
        if width + w + ellipsis_w > max_px {
            break;
        }
        out.push(ch);
        width += w;
    }
    if !out.is_empty() {
        out.push(ellipsis);
    }
    out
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

    fn non_background_pixels(canvas: &Canvas, theme: &Theme) -> usize {
        let bg = theme.background.to_xrgb();
        canvas.pixels().iter().filter(|&&px| px != bg).count()
    }

    #[test]
    fn chapter_badge_draws_inside_the_body() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let style = ChapterBadgeStyle::from_theme(&theme);
        let mut canvas = Canvas::new(400, 200);
        canvas.fill(theme.background);
        let area = Rect::new(0.0, 0.0, 400.0, 200.0);
        let rect = draw_chapter_badge(
            &mut fonts,
            &mut canvas.as_mut(),
            area,
            "現在の章",
            &theme,
            style,
        )
        .expect("badge");
        assert!(non_background_pixels(&canvas, &theme) > 0);
        assert!(rect.x >= area.x && rect.y >= area.y);
        assert!(rect.x + rect.width <= area.x + area.width + 0.01);
        assert!(rect.y + rect.height <= area.y + area.height + 0.01);
    }

    #[test]
    fn long_chapter_titles_are_truncated_to_the_max_width() {
        let title = "very long chapter title ".repeat(20);
        let fitted = fit_title(&title, 120.0, 12.0);
        assert!(fitted.ends_with('\u{2026}'));
        assert!(estimate_text_width(&fitted, 12.0) <= 120.0 + 12.0);
    }

    #[test]
    fn empty_or_degenerate_areas_are_skipped() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let mut canvas = Canvas::new(10, 10);
        assert!(
            draw_chapter_badge(
                &mut fonts,
                &mut canvas.as_mut(),
                Rect::new(0.0, 0.0, 100.0, 100.0),
                "   ",
                &theme,
                ChapterBadgeStyle::from_theme(&theme),
            )
            .is_none()
        );
        assert!(
            draw_chapter_badge(
                &mut fonts,
                &mut canvas.as_mut(),
                Rect::new(0.0, 0.0, 0.0, 100.0),
                "title",
                &theme,
                ChapterBadgeStyle::from_theme(&theme),
            )
            .is_none()
        );
    }
}
