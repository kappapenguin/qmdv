//! Tab bar geometry, hit testing and drawing.
//!
//! Geometry is computed without fonts so it can be unit-tested headlessly; the
//! actual text rasterization happens in [`draw_tab_bar`] through the shared
//! glyph cache. The app owns the mapping from tab indices to its tab ids.

use std::sync::Arc;

use crate::canvas::CanvasMut;

use crate::draw::{fill_rect, Clip};
use crate::fonts::Fonts;
use crate::theme::Theme;
use crate::ui::{draw_text, estimate_text_width, UiText};
use crate::Rect;

/// Title and status of one tab, as needed by the tab bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabBarItem {
    /// Shared title; the app caches the string and only clones the handle.
    pub title: Arc<str>,
    pub active: bool,
    pub updated: bool,
    pub error: bool,
}

impl TabBarItem {
    pub fn new(title: impl Into<Arc<str>>, active: bool) -> Self {
        Self {
            title: title.into(),
            active,
            updated: false,
            error: false,
        }
    }
}

/// Metrics of the tab bar. Colors come from [`Theme`] at draw time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabBarStyle {
    pub height: f32,
    pub font_size: f32,
    pub padding_x: f32,
    pub tab_gap: f32,
    pub min_width: f32,
    pub max_width: f32,
    pub close_size: f32,
}

impl Default for TabBarStyle {
    fn default() -> Self {
        Self {
            height: 34.0,
            font_size: 13.0,
            padding_x: 10.0,
            tab_gap: 2.0,
            min_width: 72.0,
            max_width: 240.0,
            close_size: 18.0,
        }
    }
}

impl TabBarStyle {
    /// Metrics scaled by the theme's body font size (zoom × window DPI).
    ///
    /// The upper bound covers a 4× DPI window so the chrome never shrinks
    /// relative to the (physical) body text on high-DPI displays.
    pub fn from_theme(theme: &Theme) -> Self {
        let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
        let base = Self::default();
        Self {
            height: base.height * scale,
            font_size: base.font_size * scale,
            padding_x: base.padding_x * scale,
            tab_gap: base.tab_gap * scale,
            min_width: base.min_width * scale,
            max_width: base.max_width * scale,
            close_size: base.close_size * scale,
        }
    }
}

/// Device-space geometry of one visible tab.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabRect {
    /// Index into the item slice passed to [`TabBarLayout::compute`].
    pub index: usize,
    /// Full tab rectangle (may extend past the right edge when clipped).
    pub rect: Rect,
    /// Visible width (<= `rect.width`).
    pub visible_width: f32,
    /// Close-button rectangle.
    pub close: Rect,
}

/// Result of a click at a point in the tab bar area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabHit {
    /// Activate the tab at this index.
    Tab(usize),
    /// Close the tab at this index.
    Close(usize),
    /// Empty bar area or below the bar (body).
    Background,
}

/// Computed tab bar layout for one frame.
#[derive(Debug, Clone)]
pub struct TabBarLayout {
    pub tabs: Vec<TabRect>,
    pub width: f32,
    pub style: TabBarStyle,
}

impl TabBarLayout {
    /// Lay out tabs left-to-right, clipping at `available_width`.
    pub fn compute(items: &[TabBarItem], available_width: f32, style: TabBarStyle) -> Self {
        Self::compute_with_inset(items, available_width, style, 0.0)
    }

    /// Like [`TabBarLayout::compute`], but leaves `left_inset` logical pixels
    /// free at the left edge (e.g. for a sidebar-open button).
    ///
    /// Tabs start at `left_inset`; clipping and the visible width still
    /// respect `available_width`.
    pub fn compute_with_inset(
        items: &[TabBarItem],
        available_width: f32,
        style: TabBarStyle,
        left_inset: f32,
    ) -> Self {
        let available_width = if available_width.is_finite() {
            available_width.max(0.0)
        } else {
            0.0
        };
        let left_inset = if left_inset.is_finite() {
            left_inset.max(0.0)
        } else {
            0.0
        };
        let mut tabs = Vec::new();
        let mut x = left_inset;
        for (index, item) in items.iter().enumerate() {
            if x >= available_width {
                break;
            }
            let text_width = estimate_text_width(item.title.as_ref(), style.font_size);
            let width = (style.padding_x * 2.0 + text_width + style.close_size + style.tab_gap)
                .clamp(style.min_width, style.max_width);
            let visible_width = width.min(available_width - x);
            if visible_width <= 0.0 {
                break;
            }
            let rect = Rect::new(x, 0.0, width, style.height);
            let close = Rect::new(
                x + width - style.padding_x - style.close_size,
                (style.height - style.close_size) * 0.5,
                style.close_size,
                style.close_size,
            );
            tabs.push(TabRect {
                index,
                rect,
                visible_width,
                close,
            });
            x += width + style.tab_gap;
        }
        Self {
            tabs,
            width: available_width,
            style,
        }
    }

    /// Classify a click at device-space `(x, y)`.
    pub fn hit_test(&self, x: f32, y: f32) -> TabHit {
        if y < 0.0 || y >= self.style.height {
            return TabHit::Background;
        }
        for tab in &self.tabs {
            let left = tab.rect.x;
            let right = left + tab.visible_width;
            if x < left || x >= right {
                continue;
            }
            let close_right = tab.close.x + tab.close.width;
            let close_visible = close_right <= right + 0.01;
            if close_visible && x >= tab.close.x && x < close_right {
                return TabHit::Close(tab.index);
            }
            return TabHit::Tab(tab.index);
        }
        TabHit::Background
    }
}

/// Draw the tab bar into `canvas`. The bar is drawn at `origin_y` (the toolbar
/// occupies the strip above it); `origin_y` is 0 in the plain test layout.
pub fn draw_tab_bar(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    items: &[TabBarItem],
    layout: &TabBarLayout,
    theme: &Theme,
) {
    draw_tab_bar_at(fonts, canvas, items, layout, theme, 0.0);
}

/// Draw the tab bar at `origin_y` in device logical pixels.
pub fn draw_tab_bar_at(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    items: &[TabBarItem],
    layout: &TabBarLayout,
    theme: &Theme,
    origin_y: f32,
) {
    let style = layout.style;
    let bar_width = layout.width;
    let bar_clip = Clip::from_rect(Rect::new(0.0, origin_y, bar_width, style.height), canvas);
    fill_rect(
        canvas,
        0.0,
        origin_y,
        bar_width,
        style.height,
        theme.tab_bar_bg,
        &bar_clip,
    );

    for tab in &layout.tabs {
        let Some(item) = items.get(tab.index) else {
            continue;
        };
        let bg = if item.active {
            theme.tab_active_bg
        } else {
            theme.tab_inactive_bg
        };
        let clip = Clip::from_rect(
            Rect::new(tab.rect.x, origin_y, tab.visible_width, style.height),
            canvas,
        );
        fill_rect(
            canvas,
            tab.rect.x,
            origin_y,
            tab.visible_width,
            style.height,
            bg,
            &clip,
        );

        let title_color = if item.error {
            theme.tab_error
        } else if item.active {
            theme.tab_active_text
        } else {
            theme.tab_text
        };

        let text_x = tab.rect.x + style.padding_x;
        let marker_width = if item.updated {
            style.font_size * 0.9
        } else {
            0.0
        };
        let text_right =
            (tab.close.x - style.tab_gap - marker_width).min(tab.rect.x + tab.visible_width - 2.0);
        let text_width = (text_right - text_x).max(0.0);
        let text_y = origin_y + (style.height - style.font_size * 1.3) * 0.5;
        draw_text(
            fonts,
            canvas,
            UiText {
                text: item.title.as_ref(),
                x: text_x,
                y: text_y,
                font_size: style.font_size,
                color: title_color,
                clip: Rect::new(text_x, text_y, text_width, style.font_size * 1.3),
            },
        );

        if item.updated {
            let marker_clip = Rect::new(
                tab.close.x - marker_width,
                text_y,
                marker_width.max(1.0),
                style.height,
            );
            draw_text(
                fonts,
                canvas,
                UiText {
                    text: "\u{25cf}",
                    x: tab.close.x - marker_width,
                    y: text_y,
                    font_size: style.font_size * 0.7,
                    color: theme.tab_updated,
                    clip: marker_clip,
                },
            );
        }

        if tab.close.x + tab.close.width <= tab.rect.x + tab.visible_width + 0.01 {
            let close_clip = Rect::new(
                tab.close.x,
                origin_y + tab.close.y,
                tab.close.width,
                tab.close.height,
            );
            draw_text(
                fonts,
                canvas,
                UiText {
                    text: "\u{00d7}",
                    x: tab.close.x + 2.0,
                    y: origin_y + tab.close.y,
                    font_size: style.font_size * 1.1,
                    color: theme.tab_close,
                    clip: close_clip,
                },
            );
        }
    }

    // Bottom border of the bar.
    let border = Rect::new(0.0, origin_y + style.height - 1.0, bar_width, 1.0);
    let border_clip = Clip::from_rect(border, canvas);
    fill_rect(
        canvas,
        border.x,
        border.y,
        border.width,
        border.height,
        theme.tab_border,
        &border_clip,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(titles: &[&str]) -> Vec<TabBarItem> {
        titles
            .iter()
            .enumerate()
            .map(|(i, t)| TabBarItem::new(*t, i == 0))
            .collect()
    }

    #[test]
    fn close_button_scales_with_the_zoom_level() {
        let mut theme = Theme::light();
        let normal = TabBarStyle::from_theme(&theme);
        theme.base_font_size *= 1.5;
        let zoomed = TabBarStyle::from_theme(&theme);
        assert!(zoomed.close_size > normal.close_size);
        assert!(
            (zoomed.close_size / zoomed.font_size - normal.close_size / normal.font_size).abs()
                < 0.001
        );
    }

    #[test]
    fn tab_metrics_keep_scaling_up_to_4x_dpi() {
        // The theme font size is physical, so a 200% / 400% window must scale
        // the tab bar instead of hitting the old 1.6 cap.
        let mut theme = Theme::light();
        theme.base_font_size = 32.0;
        let at_2x = TabBarStyle::from_theme(&theme);
        assert!((at_2x.height - TabBarStyle::default().height * 2.0).abs() < 0.01);
        assert!((at_2x.close_size - TabBarStyle::default().close_size * 2.0).abs() < 0.01);

        theme.base_font_size = 64.0;
        let at_4x = TabBarStyle::from_theme(&theme);
        assert!((at_4x.height - TabBarStyle::default().height * 4.0).abs() < 0.01);
    }

    #[test]
    fn tab_width_metrics_scale_with_dpi() {
        let base = TabBarStyle::default();
        for (font_size, factor) in [(32.0, 2.0), (48.0, 3.0)] {
            let mut theme = Theme::light();
            theme.base_font_size = font_size;
            let style = TabBarStyle::from_theme(&theme);
            assert!((style.padding_x - base.padding_x * factor).abs() < 0.01);
            assert!((style.tab_gap - base.tab_gap * factor).abs() < 0.01);
            assert!((style.min_width - base.min_width * factor).abs() < 0.01);
            assert!((style.max_width - base.max_width * factor).abs() < 0.01);
            // The close button must always fit inside the smallest tab, or it
            // would overlap the title after scaling.
            assert!(
                style.min_width >= style.close_size + style.padding_x * 2.0,
                "min_width {} < close {} + padding {}",
                style.min_width,
                style.close_size,
                style.padding_x
            );
            let items = items(&["a.md", "b.md"]);
            let layout = TabBarLayout::compute(&items, 1600.0 * factor, style);
            for tab in &layout.tabs {
                assert!(tab.close.x + tab.close.width <= tab.rect.x + tab.rect.width + 0.01);
            }
        }
        let mut theme = Theme::light();
        theme.base_font_size = 32.0;
        let at_2x = TabBarStyle::from_theme(&theme);
        assert!(
            (at_2x.min_width - TabBarStyle::default().min_width * 2.0).abs() < 0.01,
            "min_width must scale with the DPI"
        );
    }

    #[test]
    fn tabs_are_laid_out_left_to_right() {
        let items = items(&["a.md", "b.md"]);
        let layout = TabBarLayout::compute(&items, 800.0, TabBarStyle::default());
        assert_eq!(layout.tabs.len(), 2);
        assert!(layout.tabs[0].rect.x < layout.tabs[1].rect.x);
        assert!(layout.tabs[0].rect.x >= 0.0);
        assert!(layout.tabs[1].rect.x >= layout.tabs[0].rect.x + layout.tabs[0].rect.width);
    }

    #[test]
    fn tab_title_hit_activates() {
        let items = items(&["a.md", "b.md"]);
        let layout = TabBarLayout::compute(&items, 800.0, TabBarStyle::default());
        let tab = layout.tabs[1];
        let x = tab.rect.x + tab.rect.width * 0.25;
        assert_eq!(layout.hit_test(x, 10.0), TabHit::Tab(1));
    }

    #[test]
    fn close_button_hit_closes() {
        let items = items(&["a.md"]);
        let layout = TabBarLayout::compute(&items, 800.0, TabBarStyle::default());
        let close = layout.tabs[0].close;
        assert_eq!(
            layout.hit_test(close.x + close.width * 0.5, close.y + close.height * 0.5),
            TabHit::Close(0)
        );
    }

    #[test]
    fn body_and_empty_space_are_background() {
        let items = items(&["a.md", "b.md"]);
        let layout = TabBarLayout::compute(&items, 800.0, TabBarStyle::default());
        assert_eq!(layout.hit_test(799.0, 10.0), TabHit::Background);
        assert_eq!(layout.hit_test(10.0, 100.0), TabHit::Background);
    }

    #[test]
    fn narrow_window_clips_and_hides_off_screen_tabs() {
        let items = items(&["a.md", "b.md", "c.md", "d.md"]);
        let layout = TabBarLayout::compute(&items, 150.0, TabBarStyle::default());
        assert!(!layout.tabs.is_empty());
        for tab in &layout.tabs {
            assert!(tab.rect.x < 150.0);
            assert!(tab.visible_width <= tab.rect.width);
        }
        // The visible strip still resolves to a tab, not the background.
        assert!(!matches!(layout.hit_test(149.0, 10.0), TabHit::Background));
    }

    #[test]
    fn tabs_can_start_after_a_left_inset() {
        let items = items(&["a.md", "b.md", "c.md"]);
        let style = TabBarStyle::default();
        let inset = 34.0;
        let layout = TabBarLayout::compute_with_inset(&items, 260.0, style, inset);
        assert!(!layout.tabs.is_empty());
        assert!((layout.tabs[0].rect.x - inset).abs() < 0.001);
        for tab in &layout.tabs {
            assert!(tab.rect.x >= inset - 0.001);
            assert!(tab.rect.x + tab.visible_width <= 260.0 + 0.01);
        }
        // `compute` keeps the old zero-inset behaviour.
        let plain = TabBarLayout::compute(&items, 260.0, style);
        assert_eq!(plain.tabs[0].rect.x, 0.0);
        // An inset wider than the available width lays out nothing.
        let none = TabBarLayout::compute_with_inset(&items, 20.0, style, 50.0);
        assert!(none.tabs.is_empty());
    }

    #[test]
    fn truncated_tab_close_is_not_hit_testable() {
        // One wide tab clipped so its close button falls outside the visible area.
        let items = items(&["a very long tab title that should be quite wide"]);
        let style = TabBarStyle::default();
        let layout = TabBarLayout::compute(&items, 80.0, style);
        let tab = layout.tabs[0];
        assert!(tab.visible_width < tab.rect.width);
        assert!(tab.close.x + tab.close.width > tab.rect.x + tab.visible_width);
        // Clicking the visible part must activate, never close.
        assert_eq!(layout.hit_test(40.0, 10.0), TabHit::Tab(0));
    }
}
