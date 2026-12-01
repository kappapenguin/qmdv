//! Toolbar geometry, hit testing and drawing.
//!
//! The toolbar is the full-width strip above the tab bar. Like [`crate::tabs`]
//! the geometry is computed without fonts so it can be unit-tested headlessly;
//! [`draw_toolbar`] only rasterizes the labels with the shared glyph cache.

use tiny_skia::Pixmap;

use crate::draw::{fill_rect, Clip};
use crate::fonts::Fonts;
use crate::theme::Theme;
use crate::ui::{draw_text, estimate_text_width, UiText};
use crate::Rect;

/// Logical height of the toolbar at the default zoom level.
pub const TOOLBAR_HEIGHT: f32 = 30.0;

/// A command triggered by a toolbar button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolbarAction {
    ToggleSidebar,
    OpenFile,
    OpenFolder,
    NewTab,
    NewWindow,
    Search,
    ToggleTheme,
    ZoomOut,
    ZoomReset,
    ZoomIn,
    ToggleWrap,
    Settings,
}

impl ToolbarAction {
    /// Unscaled width of the button in logical pixels. Text buttons are wider
    /// than plain icon buttons.
    fn base_width(self) -> f32 {
        match self {
            ToolbarAction::OpenFile
            | ToolbarAction::OpenFolder
            | ToolbarAction::Search
            | ToolbarAction::ToggleWrap => 34.0,
            ToolbarAction::ZoomReset => 28.0,
            _ => 24.0,
        }
    }

    /// Label drawn inside the button. The theme button is state dependent and
    /// handled by [`draw_toolbar`].
    pub fn label(self) -> &'static str {
        match self {
            ToolbarAction::ToggleSidebar => "\u{2630}", // ☰
            ToolbarAction::OpenFile => "\u{25a4}",      // ▤
            ToolbarAction::OpenFolder => "\u{25a5}",    // ▥
            ToolbarAction::NewTab => "+",
            ToolbarAction::NewWindow => "\u{29c9}", // ⧉
            ToolbarAction::Search => "Find",
            // Text-presentation sun/moon: "☀" (U+2600) is rendered as a colour
            // emoji by the Windows fallback fonts, so use "☼" (U+263C) instead.
            ToolbarAction::ToggleTheme => "\u{263e}", // ☾ (light theme)
            ToolbarAction::ZoomOut => "\u{2212}",     // −
            ToolbarAction::ZoomReset => "1:1",
            ToolbarAction::ZoomIn => "\u{ff0b}", // ＋
            ToolbarAction::ToggleWrap => "Wrap",
            ToolbarAction::Settings => "\u{2699}", // ⚙
        }
    }
}

/// What a toolbar slot is: a clickable button or the zoom percentage label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarItemKind {
    Button,
    ZoomLabel,
}

/// One laid-out toolbar item.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ButtonRect {
    /// Action of the item. The zoom label reports `ZoomReset` for
    /// identification but is not clickable.
    pub action: ToolbarAction,
    pub kind: ToolbarItemKind,
    pub rect: Rect,
}

/// Metrics of the toolbar. Colors come from [`Theme`] at draw time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarStyle {
    pub height: f32,
    pub font_size: f32,
    /// Left/right padding of the strip.
    pub padding_x: f32,
    /// Gap between adjacent items.
    pub gap: f32,
    pub button_size: f32,
    pub label_width: f32,
    /// Smallest width a button is allowed to shrink to before it is dropped.
    pub min_button_size: f32,
    /// Uniform scale derived from the theme's base font size.
    pub scale: f32,
}

impl Default for ToolbarStyle {
    fn default() -> Self {
        Self {
            height: TOOLBAR_HEIGHT,
            font_size: 12.5,
            padding_x: 6.0,
            gap: 3.0,
            button_size: 24.0,
            label_width: 42.0,
            min_button_size: 11.0,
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
            font_size: base.font_size * scale,
            padding_x: base.padding_x * scale,
            gap: base.gap * scale,
            button_size: base.button_size * scale,
            label_width: base.label_width * scale,
            min_button_size: base.min_button_size * scale,
            scale,
        }
    }
}

/// Toolbar slots from left to right.
const SLOTS: [(ToolbarItemKind, ToolbarAction); 13] = [
    (ToolbarItemKind::Button, ToolbarAction::ToggleSidebar),
    (ToolbarItemKind::Button, ToolbarAction::OpenFile),
    (ToolbarItemKind::Button, ToolbarAction::OpenFolder),
    (ToolbarItemKind::Button, ToolbarAction::NewTab),
    (ToolbarItemKind::Button, ToolbarAction::NewWindow),
    (ToolbarItemKind::Button, ToolbarAction::Search),
    (ToolbarItemKind::Button, ToolbarAction::ToggleTheme),
    (ToolbarItemKind::Button, ToolbarAction::ZoomOut),
    (ToolbarItemKind::ZoomLabel, ToolbarAction::ZoomReset),
    (ToolbarItemKind::Button, ToolbarAction::ZoomIn),
    (ToolbarItemKind::Button, ToolbarAction::ZoomReset),
    (ToolbarItemKind::Button, ToolbarAction::ToggleWrap),
    (ToolbarItemKind::Button, ToolbarAction::Settings),
];

/// Clickable actions in display order (the zoom label is excluded).
#[cfg(test)]
const ACTIONS: [ToolbarAction; 12] = [
    ToolbarAction::ToggleSidebar,
    ToolbarAction::OpenFile,
    ToolbarAction::OpenFolder,
    ToolbarAction::NewTab,
    ToolbarAction::NewWindow,
    ToolbarAction::Search,
    ToolbarAction::ToggleTheme,
    ToolbarAction::ZoomOut,
    ToolbarAction::ZoomIn,
    ToolbarAction::ZoomReset,
    ToolbarAction::ToggleWrap,
    ToolbarAction::Settings,
];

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
    /// Items shrink uniformly when the window is narrow but never below
    /// [`ToolbarStyle::min_button_size`]; items that would be narrower than
    /// that are dropped instead of being squashed into unclickable slivers.
    pub fn compute(width: f32, style: ToolbarStyle) -> Self {
        let width = width.max(0.0);
        let count = SLOTS.len() as f32;
        let available = (width - style.padding_x * 2.0 - style.gap * (count - 1.0)).max(0.0);
        let desired: Vec<f32> = SLOTS
            .iter()
            .map(|(kind, action)| match kind {
                ToolbarItemKind::Button => action.base_width() * style.scale,
                ToolbarItemKind::ZoomLabel => style.label_width,
            })
            .collect();
        let total: f32 = desired.iter().sum();
        let factor = if total > available && total > 0.0 {
            (available / total).clamp(0.0, 1.0)
        } else {
            1.0
        };

        let mut items = Vec::with_capacity(SLOTS.len());
        let mut x = style.padding_x;
        let top = (style.height - style.button_size).max(0.0) * 0.5;
        for (index, (kind, action)) in SLOTS.iter().enumerate() {
            if x >= width {
                break;
            }
            let remaining = width - x;
            let w = (desired[index] * factor).max(style.min_button_size);
            if remaining < style.min_button_size {
                break;
            }
            let w = w.min(remaining);
            items.push(ButtonRect {
                action: *action,
                kind: *kind,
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
    ///
    /// The zoom percentage label is not a button and never matches.
    pub fn hit(&self, x: f32, y: f32) -> Option<ToolbarAction> {
        if y < 0.0 || y >= self.style.height {
            return None;
        }
        for item in &self.items {
            if item.kind != ToolbarItemKind::Button {
                continue;
            }
            let r = item.rect;
            if x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height {
                return Some(item.action);
            }
        }
        None
    }
}

/// State that changes how the toolbar looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarState {
    pub sidebar_open: bool,
    pub dark: bool,
    /// The active tab is a code tab, so the wrap toggle is clickable.
    pub wrap_available: bool,
    pub wrap_on: bool,
    pub zoom: f32,
}

impl Default for ToolbarState {
    fn default() -> Self {
        Self {
            sidebar_open: true,
            dark: false,
            wrap_available: false,
            wrap_on: false,
            zoom: 1.0,
        }
    }
}

/// Draw the toolbar into the top `style.height` pixels of `pixmap`.
pub fn draw_toolbar(
    fonts: &mut Fonts,
    pixmap: &mut Pixmap,
    layout: &ToolbarLayout,
    state: &ToolbarState,
    hover: Option<ToolbarAction>,
    theme: &Theme,
) {
    let style = layout.style;
    let width = layout.width.min(pixmap.width() as f32);
    let strip = Clip::from_rect(Rect::new(0.0, 0.0, width, style.height), pixmap);
    fill_rect(
        pixmap,
        0.0,
        0.0,
        width,
        style.height,
        theme.toolbar_bg,
        &strip,
    );

    for item in &layout.items {
        let r = item.rect;
        let clip = Clip::from_rect(r, pixmap);
        let enabled = item.action != ToolbarAction::ToggleWrap || state.wrap_available;
        let active = match item.action {
            ToolbarAction::ToggleSidebar => state.sidebar_open,
            ToolbarAction::ToggleWrap => state.wrap_on,
            _ => false,
        };
        if item.kind == ToolbarItemKind::Button && enabled {
            let bg = if hover == Some(item.action) {
                Some(theme.toolbar_hover_bg)
            } else if active {
                Some(theme.toolbar_active_bg)
            } else {
                None
            };
            if let Some(bg) = bg {
                fill_rect(pixmap, r.x, r.y, r.width, r.height, bg, &clip);
            }
        }

        let text = if item.kind == ToolbarItemKind::ZoomLabel {
            format!("{:.0}%", (state.zoom * 100.0).round())
        } else if item.action == ToolbarAction::ToggleTheme {
            if state.dark {
                "\u{263c}".to_owned() // ☼ text-presentation sun
            } else {
                "\u{263e}".to_owned() // ☾
            }
        } else {
            item.action.label().to_owned()
        };
        let color = if !enabled {
            theme.toolbar_disabled
        } else if active
            || (item.kind == ToolbarItemKind::ZoomLabel && (state.zoom - 1.0).abs() > 0.001)
        {
            theme.toolbar_active_text
        } else {
            theme.toolbar_text
        };
        let text_width = estimate_text_width(&text, style.font_size).min((r.width - 4.0).max(0.0));
        let text_x = r.x + ((r.width - text_width) * 0.5).max(0.0);
        let line_height = style.font_size * 1.3;
        let text_y = r.y + (r.height - line_height) * 0.5;
        draw_text(
            fonts,
            pixmap,
            UiText {
                text: &text,
                x: text_x,
                y: text_y,
                font_size: style.font_size,
                color,
                clip: Rect::new(r.x + 1.0, r.y, (r.width - 2.0).max(1.0), r.height),
            },
        );
    }

    // Bottom border separating the toolbar from the tab bar.
    let border = Rect::new(0.0, style.height - 1.0, width, 1.0);
    let border_clip = Clip::from_rect(border, pixmap);
    fill_rect(
        pixmap,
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

    fn style() -> ToolbarStyle {
        ToolbarStyle::default()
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
    fn every_item_is_laid_out_left_to_right_without_overlap() {
        let layout = ToolbarLayout::compute(1000.0, style());
        assert_eq!(layout.items.len(), SLOTS.len());
        for pair in layout.items.windows(2) {
            assert!(pair[1].rect.x >= pair[0].rect.x + pair[0].rect.width);
        }
        let last = layout.items.last().unwrap();
        assert!(last.rect.x + last.rect.width <= 1000.0 + 0.01);
        assert!(layout.items.iter().all(|item| item.rect.height > 0.0));
        // The zoom label sits between the zoom-out and zoom-in buttons.
        let label = layout
            .items
            .iter()
            .find(|item| item.kind == ToolbarItemKind::ZoomLabel)
            .expect("zoom label");
        assert!(label.rect.width > 0.0);
        assert_eq!(
            layout.hit(label.rect.x + label.rect.width * 0.5, label.rect.y + 2.0),
            None
        );
    }

    #[test]
    fn clicking_each_button_returns_its_action() {
        let layout = ToolbarLayout::compute(1000.0, style());
        for item in &layout.items {
            if item.kind != ToolbarItemKind::Button {
                continue;
            }
            let x = item.rect.x + item.rect.width * 0.5;
            let y = item.rect.y + item.rect.height * 0.5;
            assert_eq!(layout.hit(x, y), Some(item.action));
        }
        assert_eq!(layout.hit(999.0, 2.0), None);
        assert_eq!(layout.hit(-1.0, 2.0), None);
        assert_eq!(layout.hit(10.0, style().height + 1.0), None);
    }

    #[test]
    fn the_toolbar_holds_all_actions_in_order() {
        let layout = ToolbarLayout::compute(1000.0, style());
        let actions: Vec<_> = layout
            .items
            .iter()
            .filter(|item| item.kind == ToolbarItemKind::Button)
            .map(|item| item.action)
            .collect();
        assert_eq!(actions, ACTIONS.to_vec());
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
        // At a very narrow width nothing (or only one button) fits, but no
        // panic and no negative rectangles.
        let layout = ToolbarLayout::compute(3.0, style());
        assert!(layout.items.is_empty() || layout.items[0].rect.width > 0.0);
    }

    #[test]
    fn a_very_wide_window_keeps_the_default_button_size() {
        let style = style();
        let layout = ToolbarLayout::compute(4000.0, style);
        for item in &layout.items {
            assert!(item.rect.width <= style.button_size.max(style.label_width) + 0.01);
        }
    }
}
