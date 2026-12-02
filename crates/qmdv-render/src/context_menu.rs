//! Right-click context menu: pure layout/hit-testing plus drawing.
//!
//! The menu is a small floating box with one row per item. Layout is font
//! independent (estimated glyph widths) so it can be tested headlessly; the
//! labels are rasterized with the shared glyph cache in [`draw_context_menu`].

use crate::canvas::CanvasMut;

use crate::draw::{fill_rect, Clip};
use crate::fonts::Fonts;
use crate::theme::Theme;
use crate::ui::{draw_text, estimate_text_width, UiText};
use crate::Rect;

/// A command in the body / tab context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Copy,
    CloseOthers,
    CloseAll,
}

/// One menu row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub label: String,
    pub action: MenuAction,
    pub enabled: bool,
}

impl MenuItem {
    pub fn new(label: impl Into<String>, action: MenuAction, enabled: bool) -> Self {
        Self {
            label: label.into(),
            action,
            enabled,
        }
    }
}

/// Metrics of the context menu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextMenuStyle {
    pub item_height: f32,
    pub font_size: f32,
    pub padding_x: f32,
    pub min_width: f32,
    /// Inner margin between the menu border and the hover rows.
    pub margin: f32,
    pub scale: f32,
}

impl Default for ContextMenuStyle {
    fn default() -> Self {
        Self {
            item_height: 26.0,
            font_size: 13.0,
            padding_x: 16.0,
            min_width: 150.0,
            margin: 4.0,
            scale: 1.0,
        }
    }
}

impl ContextMenuStyle {
    /// The upper bound covers a 4× DPI window; the theme font size is in
    /// physical pixels, so the menu keeps its logical size on high DPI.
    pub fn from_theme(theme: &Theme) -> Self {
        let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
        let base = Self::default();
        Self {
            item_height: base.item_height * scale,
            font_size: base.font_size * scale,
            padding_x: base.padding_x * scale,
            min_width: base.min_width * scale,
            margin: base.margin * scale,
            scale,
        }
    }
}

/// An open context menu.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextMenu {
    pub items: Vec<MenuItem>,
    /// Outer rectangle in window space (already clamped to the window).
    pub rect: Rect,
    /// Hovered item index.
    pub hover: Option<usize>,
}

impl ContextMenu {
    /// Lay the menu out at `(x, y)`, clamped so it stays inside the window.
    ///
    /// Returns `None` for an empty item list or a degenerate window.
    pub fn compute(
        items: Vec<MenuItem>,
        x: f32,
        y: f32,
        window_w: f32,
        window_h: f32,
        style: ContextMenuStyle,
    ) -> Option<Self> {
        if items.is_empty() || !window_w.is_finite() || !window_h.is_finite() {
            return None;
        }
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let max_text = items
            .iter()
            .map(|item| estimate_text_width(&item.label, style.font_size))
            .fold(0.0f32, f32::max);
        let width = (max_text + style.padding_x * 2.0)
            .max(style.min_width)
            .min(window_w.max(1.0));
        let height =
            (items.len() as f32 * style.item_height + style.margin * 2.0).min(window_h.max(1.0));
        let left = if x + width > window_w {
            (window_w - width).max(0.0)
        } else {
            x.max(0.0)
        };
        let top = if y + height > window_h {
            (window_h - height).max(0.0)
        } else {
            y.max(0.0)
        };
        Some(Self {
            items,
            rect: Rect::new(left, top, width, height),
            hover: None,
        })
    }

    /// Rectangle of item `index` (hover highlight / text placement).
    pub fn item_rect(&self, index: usize, style: ContextMenuStyle) -> Option<Rect> {
        if index >= self.items.len() {
            return None;
        }
        let top = self.items_top(style);
        Some(Rect::new(
            self.rect.x + style.margin,
            top + index as f32 * style.item_height,
            (self.rect.width - style.margin * 2.0).max(0.0),
            style.item_height,
        ))
    }

    fn items_top(&self, style: ContextMenuStyle) -> f32 {
        let total = self.items.len() as f32 * style.item_height;
        self.rect.y + ((self.rect.height - total) * 0.5).max(style.margin)
    }

    /// Whether the point is anywhere inside the menu box (including padding).
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.rect.x
            && x < self.rect.x + self.rect.width
            && y >= self.rect.y
            && y < self.rect.y + self.rect.height
    }

    /// Item index under a point, enabled or not.
    pub fn hit(&self, x: f32, y: f32, style: ContextMenuStyle) -> Option<usize> {
        if !self.contains(x, y) {
            return None;
        }
        let top = self.items_top(style);
        if y < top {
            return None;
        }
        let index = ((y - top) / style.item_height).floor() as usize;
        (index < self.items.len()).then_some(index)
    }

    /// Enabled item index under a point (drives the hover highlight).
    pub fn hover_at(&self, x: f32, y: f32, style: ContextMenuStyle) -> Option<usize> {
        self.hit(x, y, style)
            .filter(|index| self.items.get(*index).is_some_and(|item| item.enabled))
    }
}

/// Draw the context menu (rectangle, border, rows and hover highlight).
pub fn draw_context_menu(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    menu: &ContextMenu,
    style: ContextMenuStyle,
    theme: &Theme,
) {
    let rect = menu.rect;
    if rect.width <= 0.0 || rect.height <= 0.0 {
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
    // One-pixel border.
    for edge in [
        Rect::new(rect.x, rect.y, rect.width, 1.0),
        Rect::new(rect.x, rect.y + rect.height - 1.0, rect.width, 1.0),
        Rect::new(rect.x, rect.y, 1.0, rect.height),
        Rect::new(rect.x + rect.width - 1.0, rect.y, 1.0, rect.height),
    ] {
        fill_rect(
            canvas,
            edge.x,
            edge.y,
            edge.width,
            edge.height,
            theme.menu_border,
            &clip,
        );
    }

    let text_height = (style.font_size * 1.3).max(1.0);
    for (index, item) in menu.items.iter().enumerate() {
        let Some(row) = menu.item_rect(index, style) else {
            continue;
        };
        if menu.hover == Some(index) && item.enabled {
            fill_rect(
                canvas,
                row.x,
                row.y,
                row.width,
                row.height,
                theme.menu_hover_bg,
                &clip,
            );
        }
        let color = if item.enabled {
            theme.menu_text
        } else {
            theme.menu_disabled
        };
        let text_x = row.x + style.padding_x * 0.5;
        let text_y = row.y + (row.height - text_height) * 0.5;
        draw_text(
            fonts,
            canvas,
            UiText {
                text: &item.label,
                x: text_x,
                y: text_y,
                font_size: style.font_size,
                color,
                clip: Rect::new(
                    row.x,
                    row.y,
                    (row.width - style.margin).max(1.0),
                    row.height,
                ),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<MenuItem> {
        vec![
            MenuItem::new("コピー", MenuAction::Copy, true),
            MenuItem::new("このタブ以外を閉じる", MenuAction::CloseOthers, true),
            MenuItem::new("すべてのタブを閉じる", MenuAction::CloseAll, true),
        ]
    }

    fn style() -> ContextMenuStyle {
        ContextMenuStyle::default()
    }

    #[test]
    fn the_menu_is_placed_at_the_pointer_with_a_minimum_width() {
        let menu = ContextMenu::compute(items(), 100.0, 80.0, 1000.0, 800.0, style()).unwrap();
        assert_eq!(menu.rect.x, 100.0);
        assert_eq!(menu.rect.y, 80.0);
        assert!(menu.rect.width >= style().min_width - 0.01);
        let expected_height = 3.0 * style().item_height + style().margin * 2.0;
        assert!((menu.rect.height - expected_height).abs() < 0.01);
        assert_eq!(menu.items.len(), 3);
    }

    #[test]
    fn the_menu_is_clamped_inside_the_window() {
        let menu = ContextMenu::compute(items(), 980.0, 790.0, 1000.0, 800.0, style()).unwrap();
        assert!(menu.rect.x >= 0.0 && menu.rect.x + menu.rect.width <= 1000.0 + 0.01);
        assert!(menu.rect.y >= 0.0 && menu.rect.y + menu.rect.height <= 800.0 + 0.01);
        // A window smaller than the menu still yields a non-negative origin.
        let menu = ContextMenu::compute(items(), 50.0, 50.0, 80.0, 40.0, style()).unwrap();
        assert_eq!(menu.rect.x, 0.0);
        assert_eq!(menu.rect.y, 0.0);
        assert!(menu.rect.width <= 80.0 + 0.01);
        assert!(menu.rect.height <= 40.0 + 0.01);
        // Invalid input is rejected.
        assert!(ContextMenu::compute(items(), f32::NAN, 0.0, 100.0, 100.0, style()).is_none());
        assert!(ContextMenu::compute(Vec::new(), 0.0, 0.0, 100.0, 100.0, style()).is_none());
    }

    #[test]
    fn rows_hit_test_within_the_clamped_box() {
        let style = style();
        let menu = ContextMenu::compute(items(), 100.0, 80.0, 1000.0, 800.0, style).unwrap();
        for index in 0..menu.items.len() {
            let row = menu.item_rect(index, style).unwrap();
            let x = row.x + row.width * 0.5;
            let y = row.y + row.height * 0.5;
            assert_eq!(menu.hit(x, y, style), Some(index));
            assert_eq!(menu.hover_at(x, y, style), Some(index));
        }
        assert_eq!(menu.hit(menu.rect.x - 5.0, menu.rect.y + 5.0, style), None);
        assert_eq!(menu.hit(menu.rect.x + 5.0, menu.rect.y - 5.0, style), None);
        assert_eq!(
            menu.hit(
                menu.rect.x + 5.0,
                menu.rect.y + menu.rect.height + 5.0,
                style
            ),
            None
        );
        // The top margin is inside the box but not over an item.
        assert_eq!(menu.hit(menu.rect.x + 5.0, menu.rect.y + 0.5, style), None);
        assert!(menu.contains(menu.rect.x + 1.0, menu.rect.y + 1.0));
    }

    #[test]
    fn disabled_items_are_hit_testable_but_do_not_hover() {
        let style = style();
        let mut items = items();
        items[0].enabled = false;
        let menu = ContextMenu::compute(items, 100.0, 80.0, 1000.0, 800.0, style).unwrap();
        let row = menu.item_rect(0, style).unwrap();
        let x = row.x + 5.0;
        let y = row.y + row.height * 0.5;
        assert_eq!(menu.hit(x, y, style), Some(0));
        assert_eq!(menu.hover_at(x, y, style), None);
        // A later enabled row still hovers.
        let row = menu.item_rect(1, style).unwrap();
        assert_eq!(
            menu.hover_at(row.x + 5.0, row.y + row.height * 0.5, style),
            Some(1)
        );
    }

    #[test]
    fn the_menu_keeps_its_labels_and_actions() {
        let menu = ContextMenu::compute(items(), 0.0, 0.0, 500.0, 500.0, style()).unwrap();
        assert_eq!(menu.items[0].action, MenuAction::Copy);
        assert_eq!(menu.items[1].action, MenuAction::CloseOthers);
        assert_eq!(menu.items[2].action, MenuAction::CloseAll);
        assert!(menu.items.iter().all(|item| !item.label.is_empty()));
    }
}
