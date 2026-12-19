//! Toolbar geometry, hit testing and drawing.
//!
//! The toolbar is the full-width strip above the tab bar and holds five icon
//! buttons. Geometry is computed without fonts so it can be unit-tested
//! headlessly; [`draw_toolbar`] rasterizes the embedded SVG icons.

use crate::canvas::CanvasMut;

use crate::Rect;
use crate::draw::{Clip, fill_rect};
use crate::icons::{Icon, draw_icon};
use crate::theme::Theme;

/// Logical height of the toolbar at the default zoom level.
pub const TOOLBAR_HEIGHT: f32 = 30.0;

/// A command triggered by a toolbar button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolbarAction {
    OpenFile,
    OpenFolder,
    Recent,
    DuplicateWindow,
    Settings,
}

impl ToolbarAction {
    /// Japanese label used for tooltips / accessibility.
    pub fn label(self) -> &'static str {
        match self {
            ToolbarAction::OpenFile => "ファイルを開く",
            ToolbarAction::OpenFolder => "フォルダを開く",
            ToolbarAction::Recent => "最近のアクセス",
            ToolbarAction::DuplicateWindow => "ウィンドウ複製",
            ToolbarAction::Settings => "設定",
        }
    }

    /// Keyboard shortcut shown in the tooltip.
    pub fn shortcut(self) -> &'static str {
        match self {
            ToolbarAction::OpenFile => "Ctrl+O",
            ToolbarAction::OpenFolder => "Ctrl+Shift+O",
            ToolbarAction::Recent => "Ctrl+H",
            ToolbarAction::DuplicateWindow => "Ctrl+N",
            ToolbarAction::Settings => "Ctrl+,",
        }
    }

    /// Icon drawn inside the button.
    pub fn icon(self) -> Icon {
        match self {
            ToolbarAction::OpenFile => Icon::FileText,
            ToolbarAction::OpenFolder => Icon::FolderOpen,
            ToolbarAction::Recent => Icon::History,
            ToolbarAction::DuplicateWindow => Icon::CopyPlus,
            ToolbarAction::Settings => Icon::Settings,
        }
    }
}

/// Buttons in display order (left to right).
pub const ACTIONS: [ToolbarAction; 5] = [
    ToolbarAction::OpenFile,
    ToolbarAction::OpenFolder,
    ToolbarAction::Recent,
    ToolbarAction::DuplicateWindow,
    ToolbarAction::Settings,
];

/// One laid-out toolbar button.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ButtonRect {
    pub action: ToolbarAction,
    pub rect: Rect,
}

/// Metrics of the toolbar. Colors come from [`Theme`] at draw time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarStyle {
    pub height: f32,
    /// Preferred (square) button size.
    pub button_size: f32,
    /// Left/right padding of the strip.
    pub padding_x: f32,
    /// Gap between adjacent buttons.
    pub gap: f32,
    /// Smallest width a button is allowed to shrink to before it is dropped.
    pub min_button_size: f32,
    /// Uniform scale derived from the theme's base font size.
    pub scale: f32,
}

impl Default for ToolbarStyle {
    fn default() -> Self {
        Self {
            height: TOOLBAR_HEIGHT,
            button_size: 28.0,
            padding_x: 8.0,
            gap: 4.0,
            min_button_size: 14.0,
            scale: 1.0,
        }
    }
}

impl ToolbarStyle {
    /// Scale the fixed metrics with the theme's base font size (zoom × DPI).
    ///
    /// The upper bound covers a 4× DPI window so the toolbar never shrinks
    /// relative to the (physical) body text on high-DPI displays.
    pub fn from_theme(theme: &Theme) -> Self {
        let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
        let base = Self::default();
        Self {
            height: base.height * scale,
            button_size: base.button_size * scale,
            padding_x: base.padding_x * scale,
            gap: base.gap * scale,
            min_button_size: base.min_button_size * scale,
            scale,
        }
    }
}

/// Computed toolbar layout for one frame.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbarLayout {
    pub items: Vec<ButtonRect>,
    pub width: f32,
    pub style: ToolbarStyle,
}

impl ToolbarLayout {
    /// Lay out the toolbar for a window of `width` logical pixels.
    ///
    /// Buttons shrink uniformly when the window is narrow but never below
    /// [`ToolbarStyle::min_button_size`]; buttons that would be narrower than
    /// that are dropped instead of being squashed into unclickable slivers.
    pub fn compute(width: f32, style: ToolbarStyle) -> Self {
        let width = if width.is_finite() {
            width.max(0.0)
        } else {
            0.0
        };
        let count = ACTIONS.len() as f32;
        let available = (width - style.padding_x * 2.0 - style.gap * (count - 1.0)).max(0.0);
        let desired: Vec<f32> = ACTIONS.iter().map(|_| style.button_size).collect();
        let total: f32 = desired.iter().sum();
        let factor = if total > available && total > 0.0 {
            (available / total).clamp(0.0, 1.0)
        } else {
            1.0
        };

        let mut items = Vec::with_capacity(ACTIONS.len());
        let mut x = style.padding_x;
        let top = ((style.height - style.button_size) * 0.5).max(0.0);
        for (index, action) in ACTIONS.iter().enumerate() {
            if x >= width {
                break;
            }
            let remaining = width - x;
            if remaining < style.min_button_size {
                break;
            }
            let w = (desired[index] * factor)
                .max(style.min_button_size)
                .min(remaining);
            items.push(ButtonRect {
                action: *action,
                rect: Rect::new(x, top, w, style.button_size),
            });
            x += w + style.gap;
        }

        Self {
            items,
            width,
            style,
        }
    }

    /// Action under a point in window space, if any.
    pub fn hit(&self, x: f32, y: f32) -> Option<ToolbarAction> {
        if !x.is_finite() || !y.is_finite() || y < 0.0 || y >= self.style.height {
            return None;
        }
        for item in &self.items {
            let r = item.rect;
            if x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height {
                return Some(item.action);
            }
        }
        None
    }
}

/// Draw the toolbar into the top `style.height` pixels of `canvas`.
pub fn draw_toolbar(
    canvas: &mut CanvasMut<'_>,
    layout: &ToolbarLayout,
    hover: Option<ToolbarAction>,
    theme: &Theme,
) {
    let style = layout.style;
    let width = layout.width.min(canvas.width() as f32).max(0.0);
    let height = style.height.min(canvas.height() as f32).max(0.0);
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let strip = Clip::from_rect(Rect::new(0.0, 0.0, width, height), canvas);
    fill_rect(canvas, 0.0, 0.0, width, height, theme.toolbar_bg, &strip);

    for item in &layout.items {
        let r = item.rect;
        if r.width <= 0.0 || r.height <= 0.0 {
            continue;
        }
        let hovered = hover == Some(item.action);
        if hovered {
            let clip = Clip::from_rect(r, canvas);
            fill_rect(
                canvas,
                r.x,
                r.y,
                r.width,
                r.height,
                theme.toolbar_hover_bg,
                &clip,
            );
        }
        let icon_size = (r.width.min(r.height) * 0.6).max(1.0);
        let icon_x = r.x + (r.width - icon_size) * 0.5;
        let icon_y = r.y + (r.height - icon_size) * 0.5;
        let color = if hovered {
            theme.toolbar_active_text
        } else {
            theme.toolbar_text
        };
        draw_icon(canvas, item.action.icon(), icon_x, icon_y, icon_size, color);
    }

    // Bottom border separating the toolbar from the tab bar.
    let border = Rect::new(0.0, height - 1.0, width, 1.0);
    let border_clip = Clip::from_rect(border, canvas);
    fill_rect(
        canvas,
        border.x,
        border.y,
        border.width,
        border.height,
        theme.toolbar_border,
        &border_clip,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;

    fn style() -> ToolbarStyle {
        ToolbarStyle::default()
    }

    fn painted_in(canvas: &Canvas, rect: Rect, background: crate::Color) -> usize {
        let x0 = rect.x.floor().max(0.0) as u32;
        let y0 = rect.y.floor().max(0.0) as u32;
        let x1 = (rect.x + rect.width).ceil().min(canvas.width() as f32) as u32;
        let y1 = (rect.y + rect.height).ceil().min(canvas.height() as f32) as u32;
        let mut painted = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                if let Some(pixel) = canvas.pixel(x, y) {
                    if pixel[0] != background.r
                        || pixel[1] != background.g
                        || pixel[2] != background.b
                    {
                        painted += 1;
                    }
                }
            }
        }
        painted
    }

    #[test]
    fn style_scales_with_zoom() {
        let mut theme = Theme::light();
        let normal = ToolbarStyle::from_theme(&theme);
        theme.base_font_size *= 1.5;
        let zoomed = ToolbarStyle::from_theme(&theme);
        assert!(zoomed.height > normal.height);
        assert!(zoomed.button_size > normal.button_size);
    }

    #[test]
    fn toolbar_metrics_keep_scaling_up_to_4x_dpi() {
        let mut theme = Theme::light();
        theme.base_font_size = 64.0;
        let style = ToolbarStyle::from_theme(&theme);
        assert!((style.height - ToolbarStyle::default().height * 4.0).abs() < 0.01);
        assert!((style.button_size - ToolbarStyle::default().button_size * 4.0).abs() < 0.01);
    }

    #[test]
    fn the_toolbar_holds_exactly_five_actions_in_order() {
        let layout = ToolbarLayout::compute(1000.0, style());
        let actions: Vec<_> = layout.items.iter().map(|item| item.action).collect();
        assert_eq!(actions, ACTIONS.to_vec());
        assert_eq!(actions.len(), 5);
        // Labels and shortcuts are the documented Japanese / Ctrl combos.
        assert_eq!(ToolbarAction::OpenFile.label(), "ファイルを開く");
        assert_eq!(ToolbarAction::OpenFolder.label(), "フォルダを開く");
        assert_eq!(ToolbarAction::Recent.label(), "最近のアクセス");
        assert_eq!(ToolbarAction::DuplicateWindow.label(), "ウィンドウ複製");
        assert_eq!(ToolbarAction::Settings.label(), "設定");
        assert_eq!(ToolbarAction::OpenFile.shortcut(), "Ctrl+O");
        assert_eq!(ToolbarAction::OpenFolder.shortcut(), "Ctrl+Shift+O");
        assert_eq!(ToolbarAction::Recent.shortcut(), "Ctrl+H");
        assert_eq!(ToolbarAction::DuplicateWindow.shortcut(), "Ctrl+N");
        assert_eq!(ToolbarAction::Settings.shortcut(), "Ctrl+,");
        assert_eq!(ToolbarAction::Recent.icon(), Icon::History);
        assert_ne!(ToolbarAction::Recent.icon(), ToolbarAction::OpenFile.icon());
    }

    #[test]
    fn buttons_are_laid_out_left_to_right_without_overlap() {
        let layout = ToolbarLayout::compute(1000.0, style());
        for pair in layout.items.windows(2) {
            assert!(pair[1].rect.x >= pair[0].rect.x + pair[0].rect.width);
        }
        let last = layout.items.last().unwrap();
        assert!(last.rect.x + last.rect.width <= 1000.0 + 0.01);
        assert!(layout.items.iter().all(|item| item.rect.height > 0.0));
        assert_eq!(layout.items[0].rect.x, style().padding_x);
    }

    #[test]
    fn clicking_each_button_returns_its_action() {
        let layout = ToolbarLayout::compute(1000.0, style());
        for item in &layout.items {
            let x = item.rect.x + item.rect.width * 0.5;
            let y = item.rect.y + item.rect.height * 0.5;
            assert_eq!(layout.hit(x, y), Some(item.action));
        }
        assert_eq!(layout.hit(999.0, 2.0), None);
        assert_eq!(layout.hit(-1.0, 2.0), None);
        assert_eq!(layout.hit(10.0, style().height + 1.0), None);
        assert_eq!(layout.hit(f32::NAN, 2.0), None);
    }

    #[test]
    fn narrow_windows_shrink_but_never_crush_buttons() {
        for width in [600.0, 300.0, 180.0, 120.0, 60.0, 10.0] {
            let style = style();
            let layout = ToolbarLayout::compute(width, style);
            for item in &layout.items {
                assert!(item.rect.width >= style.min_button_size - 0.01);
                assert!(item.rect.x >= 0.0);
                assert!(item.rect.x + item.rect.width <= width + 0.01);
            }
            for pair in layout.items.windows(2) {
                assert!(pair[1].rect.x >= pair[0].rect.x + pair[0].rect.width);
            }
        }
        // At a very narrow width nothing fits, but no panic and no negative
        // rectangles.
        let layout = ToolbarLayout::compute(3.0, style());
        assert!(layout.items.is_empty());
    }

    #[test]
    fn a_very_wide_window_keeps_the_default_button_size() {
        let style = style();
        let layout = ToolbarLayout::compute(4000.0, style);
        for item in &layout.items {
            assert!(item.rect.width <= style.button_size + 0.01);
        }
    }

    #[test]
    fn drawing_paints_icon_pixels() {
        let theme = Theme::light();
        let layout = ToolbarLayout::compute(400.0, style());
        let mut canvas = Canvas::new(400, 40);
        canvas.fill(theme.background);
        draw_toolbar(&mut canvas.as_mut(), &layout, None, &theme);
        for item in &layout.items {
            assert!(
                painted_in(&canvas, item.rect, theme.toolbar_bg) > 0,
                "{:?} drew no icon pixels",
                item.action
            );
        }
    }
}
