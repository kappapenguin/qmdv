//! Bottom search bar: query text, match status and prev/next/close buttons.

use tiny_skia::Pixmap;

use crate::draw::{fill_rect, Clip};
use crate::fonts::Fonts;
use crate::icons::{draw_icon, Icon};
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

/// A clickable search-bar button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchBarAction {
    Prev,
    Next,
    Close,
}

/// Geometry of one search-bar frame: query area, status and icon buttons.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchBarLayout {
    pub rect: Rect,
    pub style: SearchBarStyle,
    pub status: String,
    /// Buttons right to left: `Prev`, `Next`, `Close` (left to right).
    pub buttons: Vec<(SearchBarAction, Rect)>,
    /// Width of the left query area.
    pub text_width: f32,
}

impl SearchBarLayout {
    /// Lay out the bar for `rect`.
    ///
    /// Buttons are right-aligned (Prev, Next, Close from left to right), the
    /// status text is reserved to their left, and the remaining left area is
    /// the query text field.
    pub fn compute(rect: Rect, style: SearchBarStyle, status: &str, has_matches: bool) -> Self {
        let _ = has_matches; // geometry is independent of the match state
        let width = if rect.width.is_finite() {
            rect.width.max(0.0)
        } else {
            0.0
        };
        let height = if rect.height.is_finite() {
            rect.height.max(0.0)
        } else {
            0.0
        };
        let rect = Rect::new(rect.x, rect.y, width, height);
        let padding = style.padding.max(0.0);
        let scale = (height / SearchBarStyle::default().height).clamp(0.5, 4.0);
        let button_size = (height - 8.0 * scale).clamp(12.0 * scale, 40.0 * scale);
        let gap = 2.0 * scale;
        let total_buttons = button_size * 3.0 + gap * 2.0;
        let buttons_left = (rect.x + rect.width - padding - total_buttons).max(rect.x + padding);
        let top = rect.y + (height - button_size) * 0.5;

        let mut buttons = Vec::with_capacity(3);
        for (index, action) in [
            SearchBarAction::Prev,
            SearchBarAction::Next,
            SearchBarAction::Close,
        ]
        .into_iter()
        .enumerate()
        {
            buttons.push((
                action,
                Rect::new(
                    buttons_left + index as f32 * (button_size + gap),
                    top,
                    button_size,
                    button_size,
                ),
            ));
        }

        let status_width = if status.is_empty() {
            0.0
        } else {
            estimate_text_width(status, style.font_size)
        };
        let status_reserve = if status_width > 0.0 {
            status_width + padding
        } else {
            0.0
        };
        let text_width = (buttons_left - padding - status_reserve - (rect.x + padding)).max(0.0);

        Self {
            rect,
            style,
            status: status.to_owned(),
            buttons,
            text_width,
        }
    }

    /// Classify a click at device-space `(x, y)`.
    ///
    /// Prev/Next only report while `has_matches`, Close always does.
    pub fn hit(&self, x: f32, y: f32, has_matches: bool) -> Option<SearchBarAction> {
        let rect = self.rect;
        if !x.is_finite()
            || !y.is_finite()
            || x < rect.x
            || x >= rect.x + rect.width
            || y < rect.y
            || y >= rect.y + rect.height
        {
            return None;
        }
        for (action, button) in &self.buttons {
            let enabled = *action == SearchBarAction::Close || has_matches;
            if !enabled {
                continue;
            }
            if x >= button.x
                && x < button.x + button.width
                && y >= button.y
                && y < button.y + button.height
            {
                return Some(*action);
            }
        }
        None
    }
}

/// Draw the search bar described by `layout`.
#[allow(clippy::too_many_arguments)]
pub fn draw_search_bar(
    fonts: &mut Fonts,
    pixmap: &mut Pixmap,
    layout: &SearchBarLayout,
    theme: &Theme,
    query: &str,
    preedit: &str,
    hover: Option<SearchBarAction>,
    has_matches: bool,
) {
    let rect = layout.rect;
    let style = layout.style;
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
    let text_x = rect.x + style.padding;
    let text_width = layout.text_width;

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

    // Status text immediately left of the buttons.
    if !layout.status.is_empty() {
        let width = estimate_text_width(&layout.status, style.font_size);
        let first_button = layout.buttons.first().map(|(_, rect)| *rect);
        if let Some(first) = first_button {
            // Never draw the status over the sidebar when the bar is narrow.
            let min_x = layout.rect.x + style.padding;
            let max_x = first.x - style.padding;
            if max_x > min_x {
                let x = (max_x - width).max(min_x);
                draw_text(
                    fonts,
                    pixmap,
                    UiText {
                        text: &layout.status,
                        x,
                        y: text_y,
                        font_size: style.font_size,
                        color: if layout.status == "見つかりません" {
                            theme.tab_error
                        } else {
                            theme.sidebar_dir
                        },
                        clip: Rect::new(min_x, text_y, (max_x - min_x).max(1.0), text_height),
                    },
                );
            }
        }
    }

    // Prev / Next / Close icon buttons.
    for (action, button) in &layout.buttons {
        let enabled = *action == SearchBarAction::Close || has_matches;
        if enabled && hover == Some(*action) {
            let button_clip = Clip::from_rect(*button, pixmap);
            fill_rect(
                pixmap,
                button.x,
                button.y,
                button.width,
                button.height,
                theme.toolbar_hover_bg,
                &button_clip,
            );
        }
        let icon = match action {
            SearchBarAction::Prev => Icon::ChevronUp,
            SearchBarAction::Next => Icon::ChevronDown,
            SearchBarAction::Close => Icon::Close,
        };
        let color = if !enabled {
            theme.toolbar_disabled
        } else if hover == Some(*action) {
            theme.toolbar_active_text
        } else {
            theme.search_bar_text
        };
        let icon_size = (button.width.min(button.height) * 0.6).max(1.0);
        draw_icon(
            pixmap,
            icon,
            button.x + (button.width - icon_size) * 0.5,
            button.y + (button.height - icon_size) * 0.5,
            icon_size,
            color,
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

    fn layout(width: f32, status: &str) -> SearchBarLayout {
        SearchBarLayout::compute(
            Rect::new(0.0, 100.0, width, SearchBarStyle::default().height),
            SearchBarStyle::default(),
            status,
            true,
        )
    }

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

    #[test]
    fn buttons_are_inside_the_rect_without_overlapping() {
        let layout = layout(600.0, "3/10");
        assert_eq!(layout.buttons.len(), 3);
        assert_eq!(
            layout.buttons.iter().map(|(a, _)| *a).collect::<Vec<_>>(),
            vec![
                SearchBarAction::Prev,
                SearchBarAction::Next,
                SearchBarAction::Close
            ]
        );
        for (_, button) in &layout.buttons {
            assert!(button.x >= layout.rect.x);
            assert!(button.y >= layout.rect.y);
            assert!(button.x + button.width <= layout.rect.x + layout.rect.width + 0.01);
            assert!(button.y + button.height <= layout.rect.y + layout.rect.height + 0.01);
        }
        for pair in layout.buttons.windows(2) {
            assert!(pair[1].1.x >= pair[0].1.x + pair[0].1.width);
        }
        // The status is reserved to the left of the buttons.
        assert!(layout.text_width > 0.0);
        assert!(
            layout.text_width < layout.buttons[0].1.x,
            "query area overlaps the buttons"
        );
    }

    #[test]
    fn hit_tests_and_match_dependent_disabling() {
        let layout = layout(600.0, "");
        let center = |button: Rect| {
            (
                button.x + button.width * 0.5,
                button.y + button.height * 0.5,
            )
        };
        let (prev, next, close) = (
            layout.buttons[0].1,
            layout.buttons[1].1,
            layout.buttons[2].1,
        );
        let (px, py) = center(prev);
        let (nx, ny) = center(next);
        let (cx, cy) = center(close);
        assert_eq!(layout.hit(px, py, true), Some(SearchBarAction::Prev));
        assert_eq!(layout.hit(nx, ny, true), Some(SearchBarAction::Next));
        assert_eq!(layout.hit(cx, cy, true), Some(SearchBarAction::Close));
        // Without matches, prev/next are inert but close still works.
        assert_eq!(layout.hit(px, py, false), None);
        assert_eq!(layout.hit(nx, ny, false), None);
        assert_eq!(layout.hit(cx, cy, false), Some(SearchBarAction::Close));
        // Outside the bar is a miss.
        assert_eq!(layout.hit(px, 0.0, true), None);
        assert_eq!(layout.hit(f32::NAN, py, true), None);
    }

    #[test]
    fn drawing_paints_the_buttons() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        if fonts.db().is_empty() {
            return;
        }
        let theme = Theme::light();
        let style = SearchBarStyle::default();
        let layout =
            SearchBarLayout::compute(Rect::new(0.0, 0.0, 600.0, style.height), style, "1/2", true);
        let mut pixmap = Pixmap::new(600, 60).expect("pixmap");
        pixmap.fill(tiny_skia::Color::from_rgba8(
            theme.background.r,
            theme.background.g,
            theme.background.b,
            255,
        ));
        draw_search_bar(
            &mut fonts,
            &mut pixmap,
            &layout,
            &theme,
            "query",
            "",
            None,
            true,
        );
        for (action, button) in &layout.buttons {
            let mut painted = 0;
            let x0 = button.x as u32;
            let y0 = button.y as u32;
            let x1 = (button.x + button.width) as u32;
            let y1 = (button.y + button.height) as u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let index = ((y * pixmap.width() + x) as usize) * 4;
                    let pixel = &pixmap.data()[index..index + 4];
                    if pixel[0] != theme.search_bar_bg.r
                        || pixel[1] != theme.search_bar_bg.g
                        || pixel[2] != theme.search_bar_bg.b
                    {
                        painted += 1;
                    }
                }
            }
            assert!(painted > 0, "{action:?} drew no icon pixels");
        }
    }
}
