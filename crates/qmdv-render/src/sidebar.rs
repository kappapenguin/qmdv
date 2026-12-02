//! Sidebar directory tree drawing.
//!
//! Geometry and state live in `qmdv_core::tree`; this module only rasterizes
//! the visible rows with the shared glyph cache.

use std::path::Path;

use qmdv_core::tree::{is_markdown, paths_equal, TreeRow};
use tiny_skia::Pixmap;

use crate::draw::{fill_rect, Clip};
use crate::fonts::Fonts;
use crate::icons::{draw_icon, Icon};
use crate::theme::Theme;
use crate::ui::{draw_text, UiText};
use crate::Rect;

/// Logical width of the "sidebar close" square at the right end of the tab
/// strip.
pub const SIDEBAR_TOGGLE_WIDTH: f32 = 26.0;

/// Metrics of the sidebar. Colors come from [`Theme`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SidebarStyle {
    pub row_height: f32,
    pub font_size: f32,
    pub indent: f32,
    pub icon_width: f32,
    pub padding: f32,
    /// Height of the "ファイル / 目次" switcher strip at the top.
    pub tab_height: f32,
    /// Width of the sidebar-close toggle at the right end of the strip.
    pub toggle_width: f32,
}

impl Default for SidebarStyle {
    fn default() -> Self {
        Self {
            row_height: 22.0,
            font_size: 13.0,
            indent: 14.0,
            icon_width: 16.0,
            padding: 8.0,
            tab_height: 26.0,
            toggle_width: SIDEBAR_TOGGLE_WIDTH,
        }
    }
}

impl SidebarStyle {
    /// Scale the fixed metrics with the theme's base font size (zoom × DPI).
    ///
    /// The upper bound covers a 4× DPI window so the drawer never shrinks
    /// relative to the (physical) body text on high-DPI displays.
    pub fn from_theme(theme: &Theme) -> Self {
        let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
        let base = Self::default();
        Self {
            row_height: base.row_height * scale,
            font_size: base.font_size * scale,
            indent: base.indent * scale,
            icon_width: base.icon_width * scale,
            padding: base.padding * scale,
            tab_height: base.tab_height * scale,
            toggle_width: base.toggle_width * scale,
        }
    }
}

/// What the sidebar lists: the directory tree or the active document outline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarMode {
    Tree,
    Outline,
}

/// The part of the sidebar below the switcher strip.
pub fn sidebar_content_rect(rect: Rect, style: SidebarStyle) -> Rect {
    let tab_height = style.tab_height.min(rect.height);
    Rect::new(
        rect.x,
        rect.y + tab_height,
        rect.width,
        (rect.height - tab_height).max(0.0),
    )
}

/// Square holding the sidebar-close toggle, at the right end of the tab strip.
///
/// The height follows the (clamped) tab-strip height; the width is the smaller
/// of that height and [`SidebarStyle::toggle_width`] so the control stays
/// square even when the style asks for a wider slot.
pub fn sidebar_toggle_rect(rect: Rect, style: SidebarStyle) -> Rect {
    if !rect.width.is_finite() || !rect.height.is_finite() {
        return Rect::new(rect.x, rect.y, 0.0, 0.0);
    }
    let tab_height = style.tab_height.min(rect.height).max(0.0);
    let width = tab_height
        .min(style.toggle_width.max(0.0))
        .min(rect.width.max(0.0));
    Rect::new(rect.x + rect.width - width, rect.y, width, tab_height)
}

/// Whether `(x, y)` is inside the sidebar-close toggle square.
pub fn sidebar_toggle_hit(x: f32, y: f32, rect: Rect, style: SidebarStyle) -> bool {
    if !x.is_finite() || !y.is_finite() {
        return false;
    }
    let toggle = sidebar_toggle_rect(rect, style);
    toggle.width > 0.0
        && toggle.height > 0.0
        && x >= toggle.x
        && x < toggle.x + toggle.width
        && y >= toggle.y
        && y < toggle.y + toggle.height
}

/// Hit test the "ファイル / 目次" tabs at the top of `rect`.
///
/// `rect` is the full sidebar rectangle (including the switcher strip). The
/// strip is split at its midpoint (ファイル on the left, 目次 on the right);
/// the toggle square at the right end belongs to neither tab and returns
/// `None` (see [`sidebar_toggle_hit`]).
pub fn sidebar_tab_hit(x: f32, y: f32, rect: Rect, style: SidebarStyle) -> Option<SidebarMode> {
    if rect.width <= 0.0 || rect.height <= 0.0 || !x.is_finite() || !y.is_finite() {
        return None;
    }
    if x < rect.x || x >= rect.x + rect.width {
        return None;
    }
    let tab_height = style.tab_height.min(rect.height);
    if y < rect.y || y >= rect.y + tab_height {
        return None;
    }
    if sidebar_toggle_hit(x, y, rect, style) {
        return None;
    }
    if x < rect.x + rect.width * 0.5 {
        Some(SidebarMode::Tree)
    } else {
        Some(SidebarMode::Outline)
    }
}

/// Draw the switcher strip at the top of `rect`.
///
/// When `show_toggle` is true a [`Icon::PanelLeftClose`] square is drawn at the
/// right end and the 目次 active fill stops before it. When false the strip
/// keeps the old 50/50 split.
#[allow(clippy::too_many_arguments)]
pub fn draw_sidebar_tabs(
    fonts: &mut Fonts,
    pixmap: &mut Pixmap,
    rect: Rect,
    mode: SidebarMode,
    show_toggle: bool,
    theme: &Theme,
    style: SidebarStyle,
) {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    let height = style.tab_height.min(rect.height);
    if height <= 0.0 {
        return;
    }
    let strip = Rect::new(rect.x, rect.y, rect.width, height);
    let clip = Clip::from_rect(strip, pixmap);
    fill_rect(
        pixmap,
        strip.x,
        strip.y,
        strip.width,
        strip.height,
        theme.sidebar_tab_bg,
        &clip,
    );

    let half = strip.width * 0.5;
    let divider = strip.x + half;
    let toggle = sidebar_toggle_rect(rect, style);
    let outline_right = if show_toggle {
        toggle.x.max(strip.x)
    } else {
        strip.x + strip.width
    };
    let outline_left = divider.min(outline_right);
    let outline_width = (outline_right - outline_left).max(0.0);
    let tree_width = (divider - strip.x).max(0.0);

    let (active_x, active_w) = match mode {
        SidebarMode::Tree => (strip.x, tree_width),
        SidebarMode::Outline => (outline_left, outline_width),
    };
    fill_rect(
        pixmap,
        active_x,
        strip.y,
        active_w,
        strip.height,
        theme.sidebar_tab_active_bg,
        &clip,
    );

    let text_height = (style.font_size * 1.4).max(1.0);
    let text_y = strip.y + (strip.height - text_height) * 0.5;
    for (index, (label, tab_mode)) in [
        ("ファイル", SidebarMode::Tree),
        ("目次", SidebarMode::Outline),
    ]
    .into_iter()
    .enumerate()
    {
        let (tab_x, tab_w) = if index == 0 {
            (strip.x, tree_width)
        } else {
            (outline_left, outline_width)
        };
        if tab_w <= 0.0 {
            continue;
        }
        let color = if tab_mode == mode {
            theme.sidebar_tab_active_text
        } else {
            theme.sidebar_tab_text
        };
        draw_text(
            fonts,
            pixmap,
            UiText {
                text: label,
                x: tab_x + style.padding,
                y: text_y,
                font_size: style.font_size,
                color,
                clip: Rect::new(tab_x + 1.0, strip.y, (tab_w - 2.0).max(1.0), strip.height),
            },
        );
    }

    if show_toggle && toggle.width > 0.0 && toggle.height > 0.0 {
        let icon_size = (toggle.width.min(toggle.height) * 0.6).max(1.0);
        draw_icon(
            pixmap,
            Icon::PanelLeftClose,
            toggle.x + (toggle.width - icon_size) * 0.5,
            toggle.y + (toggle.height - icon_size) * 0.5,
            icon_size,
            theme.sidebar_tab_text,
        );
    }

    // Bottom border of the strip and the right-hand sidebar border.
    fill_rect(
        pixmap,
        strip.x,
        strip.y + strip.height - 1.0,
        strip.width,
        1.0,
        theme.sidebar_border,
        &clip,
    );
    fill_rect(
        pixmap,
        strip.x + strip.width - 1.0,
        strip.y,
        1.0,
        strip.height,
        theme.sidebar_border,
        &clip,
    );
}

/// Draw the switcher strip and the visible sidebar rows.
///
/// `scroll_y` is the tree's scroll offset in logical pixels; rows are clipped
/// to the area below the "ファイル / 目次" strip. `rect` is the full sidebar
/// rectangle (including the strip).
#[allow(clippy::too_many_arguments)]
pub fn draw_sidebar(
    fonts: &mut Fonts,
    pixmap: &mut Pixmap,
    rows: &[TreeRow],
    selected: Option<&Path>,
    scroll_y: f32,
    rect: Rect,
    mode: SidebarMode,
    show_toggle: bool,
    theme: &Theme,
    style: SidebarStyle,
    empty_text: &str,
) {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    draw_sidebar_tabs(fonts, pixmap, rect, mode, show_toggle, theme, style);
    let rect = sidebar_content_rect(rect, style);
    if rect.height <= 0.0 {
        return;
    }
    let clip = Clip::from_rect(rect, pixmap);
    fill_rect(
        pixmap,
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        theme.sidebar_bg,
        &clip,
    );

    let text_height = (style.font_size * 1.4).max(1.0);
    if rows.is_empty() {
        let y = rect.y + style.padding;
        draw_text(
            fonts,
            pixmap,
            UiText {
                text: empty_text,
                x: rect.x + style.padding,
                y,
                font_size: style.font_size,
                color: theme.sidebar_dir,
                clip: Rect::new(
                    rect.x + style.padding,
                    y,
                    (rect.width - style.padding * 2.0).max(1.0),
                    text_height,
                ),
            },
        );
    }

    for (index, row) in rows.iter().enumerate() {
        let top = rect.y + index as f32 * style.row_height - scroll_y;
        if top + style.row_height < rect.y || top > rect.y + rect.height {
            continue;
        }
        let is_selected = selected.is_some_and(|path| paths_equal(path, &row.path));
        if is_selected {
            fill_rect(
                pixmap,
                rect.x,
                top,
                rect.width,
                style.row_height,
                theme.sidebar_selected_bg,
                &clip,
            );
        }

        // The row clip is the row rect intersected with the sidebar rect: a
        // partially scrolled row keeps only its visible pixels, and a deeply
        // indented icon can never spill into the document body.
        let row_top = top.max(rect.y);
        let row_bottom = (top + style.row_height).min(rect.y + rect.height);
        if row_bottom <= row_top {
            continue;
        }
        let row_clip = Rect::new(rect.x, row_top, rect.width, row_bottom - row_top);
        let indent = style.padding + row.depth as f32 * style.indent;
        let icon = row_icon(row);
        let text_x = rect.x + indent;
        let icon_width = (rect.x + rect.width - text_x).clamp(0.0, style.icon_width);
        let text_y = top + (style.row_height - text_height) * 0.5;
        if icon_width > 0.0 {
            draw_text(
                fonts,
                pixmap,
                UiText {
                    text: icon,
                    x: text_x,
                    y: text_y,
                    font_size: style.font_size,
                    color: icon_color(row, theme),
                    clip: Rect::new(text_x, row_clip.y, icon_width, row_clip.height),
                },
            );
        }

        let name_x = text_x + style.icon_width;
        let name_width = (rect.x + rect.width - style.padding - name_x).max(0.0);
        draw_text(
            fonts,
            pixmap,
            UiText {
                text: &row.name,
                x: name_x,
                y: text_y,
                font_size: style.font_size,
                color: if row.is_dir {
                    theme.sidebar_dir
                } else {
                    theme.sidebar_text
                },
                clip: Rect::new(name_x, row_clip.y, name_width, row_clip.height),
            },
        );
    }

    // Right-hand border separating the tree from the splitter/body.
    fill_rect(
        pixmap,
        rect.x + rect.width - 1.0,
        rect.y,
        1.0,
        rect.height,
        theme.sidebar_border,
        &clip,
    );
}

/// One row of the outline (table of contents) sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineRow {
    pub text: String,
    /// Zero-based heading level (`h1` = 0).
    pub depth: u8,
    pub active: bool,
}

/// Index of the outline row at window-space `y` (before clipping/scroll).
pub fn outline_row_at(
    y: f32,
    rect_y: f32,
    scroll_y: f32,
    row_height: f32,
    rows: usize,
) -> Option<usize> {
    if !y.is_finite() || !scroll_y.is_finite() || row_height <= 0.0 {
        return None;
    }
    let local = y - rect_y + scroll_y;
    if local < 0.0 {
        return None;
    }
    let index = (local / row_height).floor() as usize;
    (index < rows).then_some(index)
}

/// Draw the outline rows in the area below the sidebar switcher strip.
#[allow(clippy::too_many_arguments)]
pub fn draw_outline(
    fonts: &mut Fonts,
    pixmap: &mut Pixmap,
    rows: &[OutlineRow],
    scroll_y: f32,
    rect: Rect,
    mode: SidebarMode,
    show_toggle: bool,
    theme: &Theme,
    style: SidebarStyle,
    empty_text: &str,
) {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    draw_sidebar_tabs(fonts, pixmap, rect, mode, show_toggle, theme, style);
    let rect = sidebar_content_rect(rect, style);
    if rect.height <= 0.0 {
        return;
    }
    let clip = Clip::from_rect(rect, pixmap);
    fill_rect(
        pixmap,
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        theme.sidebar_bg,
        &clip,
    );

    let text_height = (style.font_size * 1.4).max(1.0);
    if rows.is_empty() {
        let y = rect.y + style.padding;
        draw_text(
            fonts,
            pixmap,
            UiText {
                text: empty_text,
                x: rect.x + style.padding,
                y,
                font_size: style.font_size,
                color: theme.sidebar_dir,
                clip: Rect::new(
                    rect.x + style.padding,
                    y,
                    (rect.width - style.padding * 2.0).max(1.0),
                    text_height,
                ),
            },
        );
    }

    for (index, row) in rows.iter().enumerate() {
        let top = rect.y + index as f32 * style.row_height - scroll_y;
        if top + style.row_height < rect.y || top > rect.y + rect.height {
            continue;
        }
        if row.active {
            fill_rect(
                pixmap,
                rect.x,
                top,
                rect.width,
                style.row_height,
                theme.sidebar_selected_bg,
                &clip,
            );
        }
        let row_top = top.max(rect.y);
        let row_bottom = (top + style.row_height).min(rect.y + rect.height);
        if row_bottom <= row_top {
            continue;
        }
        let indent = style.padding + row.depth as f32 * style.indent;
        let text_x = rect.x + indent;
        let text_y = top + (style.row_height - text_height) * 0.5;
        let width = (rect.x + rect.width - style.padding - text_x).max(0.0);
        draw_text(
            fonts,
            pixmap,
            UiText {
                text: &row.text,
                x: text_x,
                y: text_y,
                font_size: style.font_size,
                color: if row.depth == 0 {
                    theme.sidebar_text
                } else {
                    theme.sidebar_dir
                },
                clip: Rect::new(text_x, row_top, width, row_bottom - row_top),
            },
        );
    }

    fill_rect(
        pixmap,
        rect.x + rect.width - 1.0,
        rect.y,
        1.0,
        rect.height,
        theme.sidebar_border,
        &clip,
    );
}

fn row_icon(row: &TreeRow) -> &'static str {
    if row.is_dir {
        if row.expanded {
            "\u{25be}" // ▾
        } else {
            "\u{25b8}" // ▸
        }
    } else if is_markdown(&row.path) {
        "\u{1f4dd}" // 📝
    } else {
        "\u{1f4c4}" // 📄
    }
}

fn icon_color(row: &TreeRow, theme: &Theme) -> crate::Color {
    if row.is_dir {
        theme.sidebar_dir
    } else {
        theme.sidebar_text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_scales_with_zoom() {
        let mut theme = Theme::light();
        let normal = SidebarStyle::from_theme(&theme);
        theme.base_font_size *= 1.5;
        let zoomed = SidebarStyle::from_theme(&theme);
        assert!(zoomed.row_height > normal.row_height);
        assert!(zoomed.font_size > normal.font_size);
    }

    #[test]
    fn deep_rows_and_partial_scroll_stay_clipped_to_the_sidebar() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        if fonts.db().is_empty() {
            return;
        }
        let theme = Theme::light();
        let mut pixmap = Pixmap::new(120, 60).expect("pixmap");
        // Sentinel fill: anything outside the sidebar rect must stay green.
        pixmap.fill(tiny_skia::Color::from_rgba8(0, 255, 0, 255));
        let rows = vec![
            TreeRow {
                path: "deep.md".into(),
                name: "deeply-indented-name.md".into(),
                depth: 12,
                is_dir: false,
                expanded: false,
            },
            TreeRow {
                path: "second.md".into(),
                name: "second.md".into(),
                depth: 1,
                is_dir: false,
                expanded: false,
            },
        ];
        // Scroll the first row half above the sidebar so it is partially visible.
        draw_sidebar(
            &mut fonts,
            &mut pixmap,
            &rows,
            None,
            11.0,
            Rect::new(0.0, 0.0, 40.0, 40.0),
            SidebarMode::Tree,
            false,
            &theme,
            SidebarStyle::default(),
            "フォルダを開いていません",
        );
        for y in 0..60u32 {
            for x in 40..120u32 {
                let idx = (y * 120 + x) as usize * 4;
                let px = &pixmap.data()[idx..idx + 4];
                assert_eq!(px, [0, 255, 0, 255], "pixel ({x},{y}) leaked outside");
            }
        }
    }

    #[test]
    fn empty_tree_draws_a_placeholder_instead_of_a_blank_panel() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        if fonts.db().is_empty() {
            return;
        }
        let theme = Theme::light();
        let mut pixmap = Pixmap::new(120, 80).expect("pixmap");
        pixmap.fill(tiny_skia::Color::from_rgba8(0, 255, 0, 255));
        draw_sidebar(
            &mut fonts,
            &mut pixmap,
            &[],
            None,
            0.0,
            Rect::new(0.0, 0.0, 60.0, 60.0),
            SidebarMode::Tree,
            true,
            &theme,
            SidebarStyle::default(),
            "フォルダを開いていません",
        );
        // Outside the sidebar rect stays untouched; the inside is painted.
        for y in 0..80u32 {
            for x in 60..120u32 {
                let idx = (y * 120 + x) as usize * 4;
                assert_eq!(&pixmap.data()[idx..idx + 4], [0, 255, 0, 255]);
            }
        }
        assert!(pixmap
            .data()
            .chunks_exact(4)
            .any(|px| px[0] != 0 || px[1] != 255 || px[2] != 0));
    }

    #[test]
    fn outline_rows_hit_test_against_their_scroll_offset() {
        let row = 22.0;
        assert_eq!(outline_row_at(10.0, 0.0, 0.0, row, 5), Some(0));
        assert_eq!(outline_row_at(45.0, 0.0, 0.0, row, 5), Some(2));
        assert_eq!(outline_row_at(10.0, 0.0, 22.0, row, 5), Some(1));
        assert_eq!(outline_row_at(10.0, 40.0, 22.0, row, 5), None);
        assert_eq!(outline_row_at(10.0, 0.0, 22.0, row, 1), None);
        assert_eq!(outline_row_at(-5.0, 0.0, 0.0, row, 5), None);
        assert_eq!(outline_row_at(f32::NAN, 0.0, 0.0, row, 5), None);
        assert_eq!(outline_row_at(10.0, 0.0, 0.0, 0.0, 5), None);
    }

    #[test]
    fn outline_draws_indented_rows_and_an_empty_message() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        if fonts.db().is_empty() {
            return;
        }
        let theme = Theme::light();
        let mut pixmap = Pixmap::new(120, 80).expect("pixmap");
        pixmap.fill(tiny_skia::Color::from_rgba8(0, 255, 0, 255));
        let rows = vec![
            OutlineRow {
                text: "Title".into(),
                depth: 0,
                active: true,
            },
            OutlineRow {
                text: "Section".into(),
                depth: 1,
                active: false,
            },
        ];
        draw_outline(
            &mut fonts,
            &mut pixmap,
            &rows,
            0.0,
            Rect::new(0.0, 0.0, 60.0, 60.0),
            SidebarMode::Outline,
            false,
            &theme,
            SidebarStyle::default(),
            "アウトラインなし",
        );
        // Outside the sidebar rect stays untouched.
        for y in 0..80u32 {
            for x in 60..120u32 {
                let idx = (y * 120 + x) as usize * 4;
                assert_eq!(&pixmap.data()[idx..idx + 4], [0, 255, 0, 255]);
            }
        }
        // Empty outlines draw the placeholder without panicking.
        draw_outline(
            &mut fonts,
            &mut pixmap,
            &[],
            0.0,
            Rect::new(0.0, 0.0, 60.0, 60.0),
            SidebarMode::Outline,
            false,
            &theme,
            SidebarStyle::default(),
            "アウトラインなし",
        );
    }

    #[test]
    fn the_sidebar_switcher_tabs_split_the_top_strip() {
        let style = SidebarStyle::default();
        let rect = Rect::new(0.0, 40.0, 200.0, 300.0);
        assert_eq!(
            sidebar_tab_hit(10.0, 45.0, rect, style),
            Some(SidebarMode::Tree)
        );
        assert_eq!(
            sidebar_tab_hit(160.0, 45.0, rect, style),
            Some(SidebarMode::Outline)
        );
        // Exactly on the divider belongs to the outline half.
        assert_eq!(
            sidebar_tab_hit(100.0, 45.0, rect, style),
            Some(SidebarMode::Outline)
        );
        // The toggle square at the right end is not a tab.
        assert_eq!(sidebar_tab_hit(190.0, 45.0, rect, style), None);
        // Below the strip and outside the sidebar are misses.
        assert_eq!(
            sidebar_tab_hit(10.0, 40.0 + style.tab_height, rect, style),
            None
        );
        assert_eq!(sidebar_tab_hit(201.0, 45.0, rect, style), None);
        assert_eq!(sidebar_tab_hit(10.0, 39.0, rect, style), None);
        assert_eq!(sidebar_tab_hit(f32::NAN, 45.0, rect, style), None);
        // Short sidebars clamp the strip to their height.
        let short = Rect::new(0.0, 0.0, 200.0, 10.0);
        assert_eq!(
            sidebar_tab_hit(10.0, 5.0, short, style),
            Some(SidebarMode::Tree)
        );
        assert_eq!(sidebar_tab_hit(10.0, 20.0, short, style), None);
    }

    #[test]
    fn the_toggle_sits_at_the_right_end_of_the_strip() {
        let style = SidebarStyle::default();
        let rect = Rect::new(10.0, 40.0, 200.0, 300.0);
        let toggle = sidebar_toggle_rect(rect, style);
        // Square, flush with the right edge, on the tab strip.
        assert!((toggle.x + toggle.width - (rect.x + rect.width)).abs() < 0.001);
        assert_eq!(toggle.y, rect.y);
        assert!((toggle.width - style.tab_height).abs() < 0.001);
        assert!((toggle.height - style.tab_height).abs() < 0.001);
        // Hit testing inside the square (and the tab hit excludes it).
        let cx = toggle.x + toggle.width * 0.5;
        let cy = toggle.y + toggle.height * 0.5;
        assert!(sidebar_toggle_hit(cx, cy, rect, style));
        assert_eq!(sidebar_tab_hit(cx, cy, rect, style), None);
        assert!(!sidebar_toggle_hit(toggle.x - 1.0, cy, rect, style));
        assert!(!sidebar_toggle_hit(cx, rect.y - 1.0, rect, style));
        assert!(!sidebar_toggle_hit(f32::NAN, cy, rect, style));
        // Shorter sidebars clamp the square to the strip height.
        let short = Rect::new(0.0, 0.0, 200.0, 10.0);
        let short_toggle = sidebar_toggle_rect(short, style);
        assert!((short_toggle.height - 10.0).abs() < 0.001);
        assert!((short_toggle.width - 10.0).abs() < 0.001);
    }

    #[test]
    fn outline_active_fill_stops_before_the_toggle() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        if fonts.db().is_empty() {
            return;
        }
        let theme = Theme::light();
        let style = SidebarStyle::default();
        let rect = Rect::new(0.0, 0.0, 200.0, 60.0);
        let toggle = sidebar_toggle_rect(rect, style);
        let mut pixmap = Pixmap::new(200, 60).expect("pixmap");
        pixmap.fill(tiny_skia::Color::from_rgba8(
            theme.background.r,
            theme.background.g,
            theme.background.b,
            255,
        ));
        draw_sidebar_tabs(
            &mut fonts,
            &mut pixmap,
            rect,
            SidebarMode::Outline,
            true,
            &theme,
            style,
        );
        let pixel = |x: f32, y: f32| {
            let index = ((y as u32 * pixmap.width() + x as u32) as usize) * 4;
            let data = pixmap.data();
            [data[index], data[index + 1], data[index + 2]]
        };
        let y = rect.y + 2.0;
        let active = theme.sidebar_tab_active_bg;
        assert_eq!(
            pixel(toggle.x - 2.0, y),
            [active.r, active.g, active.b],
            "outline active fill should extend up to the toggle"
        );
        let plain = theme.sidebar_tab_bg;
        assert_eq!(
            pixel(toggle.x + 1.0, y),
            [plain.r, plain.g, plain.b],
            "outline active fill must stop before the toggle"
        );
    }

    #[test]
    fn the_sidebar_content_starts_below_the_switcher() {
        let style = SidebarStyle::default();
        let rect = Rect::new(5.0, 40.0, 200.0, 300.0);
        let content = sidebar_content_rect(rect, style);
        assert_eq!(content.x, 5.0);
        assert!((content.y - (40.0 + style.tab_height)).abs() < 0.001);
        assert_eq!(content.width, 200.0);
        assert!((content.height - (300.0 - style.tab_height)).abs() < 0.001);
        // A rect shorter than the strip yields an empty content area.
        let tiny = sidebar_content_rect(Rect::new(0.0, 0.0, 10.0, 4.0), style);
        assert_eq!(tiny.height, 0.0);
    }

    #[test]
    fn icons_distinguish_directories_and_markdown() {
        let dir = TreeRow {
            path: "docs".into(),
            name: "docs".into(),
            depth: 0,
            is_dir: true,
            expanded: true,
        };
        let md = TreeRow {
            path: "a.md".into(),
            name: "a.md".into(),
            depth: 1,
            is_dir: false,
            expanded: false,
        };
        assert_eq!(row_icon(&dir), "\u{25be}");
        assert_eq!(row_icon(&md), "\u{1f4dd}");
    }
}
