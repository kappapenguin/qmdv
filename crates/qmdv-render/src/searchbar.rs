//! Bottom search bar drawing.

use tiny_skia::Pixmap;

use crate::draw::{fill_rect, Clip};
use crate::fonts::Fonts;
use crate::theme::Theme;
use crate::ui::{draw_text, UiText};
use crate::Rect;

/// Metrics of the search bar. Colors come from [`Theme`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SearchBarStyle {
    pub height: f32,
    pub font_size: f32,
    pub padding: f32,
}

impl Default for SearchBarStyle {
    fn default() -> Self {
        Self {
            height: 36.0,
            font_size: 14.0,
            padding: 12.0,
        }
    }
}

impl SearchBarStyle {
    /// The upper bound covers a 4× DPI window; the theme font size is in
    /// physical pixels, so the bar keeps its logical height on high DPI.
    pub fn from_theme(theme: &Theme) -> Self {
        let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
        let base = Self::default();
        Self {
            height: base.height * scale,
            font_size: base.font_size * scale,
            padding: base.padding * scale,
        }
    }
}

/// Draw the search bar at the bottom of `rect` (which is the full bar rect).
#[allow(clippy::too_many_arguments)]
pub fn draw_search_bar(
    fonts: &mut Fonts,
    pixmap: &mut Pixmap,
    rect: Rect,
    theme: &Theme,
    style: SearchBarStyle,
    query: &str,
    preedit: &str,
    status: &str,
) {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    let clip = Clip::from_rect(rect, pixmap);
    fill_rect(
        pixmap,
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        theme.search_bar_bg,
        &clip,
    );
    fill_rect(
        pixmap,
        rect.x,
        rect.y,
        rect.width,
        1.0,
        theme.search_bar_border,
        &clip,
    );

    let text_height = (style.font_size * 1.4).max(1.0);
    let text_y = rect.y + (rect.height - text_height) * 0.5;
    let status_width = if status.is_empty() {
        0.0
    } else {
        estimate_text_width(status, style.font_size) + style.padding
    };
    let text_x = rect.x + style.padding;
    let text_width = (rect.width - style.padding * 2.0 - status_width).max(0.0);

    let empty = query.is_empty() && preedit.is_empty();
    let base = if empty {
        "検索 (Ctrl+F)".to_owned()
    } else if query.is_empty() {
        "検索: ".to_owned()
    } else {
        format!("検索: {query}")
    };
    let label = format!("{base}{preedit}");
    let color = if empty {
        theme.sidebar_dir
    } else {
        theme.search_bar_text
    };
    draw_text(
        fonts,
        pixmap,
        UiText {
            text: &label,
            x: text_x,
            y: text_y,
            font_size: style.font_size,
            color,
            clip: Rect::new(text_x, text_y, text_width, text_height),
        },
    );

    // Uncommitted IME text: a simple underline instead of a full preedit
    // decoration (the OS candidate window shows the actual composition).
    if !preedit.is_empty() {
        let start = text_x + estimate_text_width(&base, style.font_size);
        let width = estimate_text_width(preedit, style.font_size);
        fill_rect(
            pixmap,
            start,
            text_y + text_height - 2.0,
            width.min((text_x + text_width - start).max(0.0)),
            1.5,
            theme.search_bar_text,
            &clip,
        );
    }

    if !empty {
        let caret_x = text_x + estimate_text_width(&label, style.font_size) + 1.0;
        if caret_x < text_x + text_width {
            fill_rect(
                pixmap,
                caret_x,
                text_y,
                1.5,
                text_height,
                theme.search_bar_text,
                &clip,
            );
        }
    }

    if !status.is_empty() {
        let width = estimate_text_width(status, style.font_size);
        let x = rect.x + rect.width - style.padding - width;
        draw_text(
            fonts,
            pixmap,
            UiText {
                text: status,
                x,
                y: text_y,
                font_size: style.font_size,
                color: if status == "見つかりません" {
                    theme.tab_error
                } else {
                    theme.sidebar_dir
                },
                clip: Rect::new(x, text_y, width.max(1.0), text_height),
            },
        );
    }
}

/// Rough text width without shaping (ASCII ~0.56em, other glyphs ~1em).
fn estimate_text_width(text: &str, font_size: f32) -> f32 {
    let em = text
        .chars()
        .map(|c| if c.is_ascii() { 0.56 } else { 1.0 })
        .sum::<f32>();
    em * font_size
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_scales_with_zoom() {
        let mut theme = Theme::light();
        let normal = SearchBarStyle::from_theme(&theme);
        theme.base_font_size *= 2.0;
        let zoomed = SearchBarStyle::from_theme(&theme);
        assert!(zoomed.height > normal.height);
        assert!(zoomed.font_size > normal.font_size);
    }

    #[test]
    fn width_estimate_grows_with_text() {
        assert!(estimate_text_width("abc", 14.0) > estimate_text_width("ab", 14.0));
        assert!(estimate_text_width("日本語", 14.0) > estimate_text_width("ab", 14.0));
    }
}
