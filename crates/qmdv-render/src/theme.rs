//! Color palette and typography metrics for rendering.

use qmdv_core::doc::AlertKind;

/// An RGBA color (straight, non-premultiplied components).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Premultiplied RGBA bytes, matching tiny-skia's pixel format.
    #[cfg(test)]
    pub(crate) fn premultiplied(self) -> [u8; 4] {
        let a = self.a as u32;
        [
            (self.r as u32 * a / 255) as u8,
            (self.g as u32 * a / 255) as u8,
            (self.b as u32 * a / 255) as u8,
            self.a,
        ]
    }

    /// Convert to a cosmic-text color.
    pub(crate) fn to_cosmic(self) -> cosmic_text::Color {
        cosmic_text::Color::rgba(self.r, self.g, self.b, self.a)
    }
}

/// Render theme: colors and typography sizes.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub background: Color,
    pub text: Color,
    pub heading: Color,
    pub link: Color,
    pub code_text: Color,
    pub code_bg: Color,
    /// Inline `` `code` `` background / foreground.
    pub inline_code_bg: Color,
    pub inline_code_fg: Color,
    /// Muted line numbers in the code view gutter.
    pub code_line_number: Color,
    pub quote_text: Color,
    pub quote_bar: Color,
    pub rule: Color,
    pub marker: Color,

    // Tables (GitHub-style grid).
    pub table_header_bg: Color,
    pub table_border: Color,

    // Task list checkboxes.
    pub task_checked: Color,
    pub task_unchecked: Color,

    // `<kbd>` keycaps and image placeholders.
    pub kbd_bg: Color,
    pub kbd_border: Color,
    pub kbd_text: Color,
    pub image_bg: Color,
    pub image_border: Color,
    pub image_text: Color,
    /// Disclosure triangle of `<details>`.
    pub details_marker: Color,

    // Mermaid diagram colors.
    pub mermaid_node_bg: Color,
    pub mermaid_node_border: Color,
    pub mermaid_node_text: Color,
    pub mermaid_edge: Color,
    pub mermaid_edge_label: Color,
    pub mermaid_title: Color,
    pub mermaid_cluster_bg: Color,
    pub mermaid_cluster_border: Color,
    pub mermaid_note_bg: Color,
    pub mermaid_note_border: Color,
    pub mermaid_grid: Color,
    /// Slice / legend / gantt palette (cycled).
    pub mermaid_palette: [Color; 6],

    // GitHub alert accent colors.
    pub alert_note: Color,
    pub alert_tip: Color,
    pub alert_important: Color,
    pub alert_warning: Color,
    pub alert_caution: Color,

    // Tab bar / window chrome colors.
    pub tab_bar_bg: Color,
    pub tab_active_bg: Color,
    pub tab_inactive_bg: Color,
    pub tab_text: Color,
    pub tab_active_text: Color,
    pub tab_border: Color,
    pub tab_close: Color,
    pub tab_updated: Color,
    pub tab_error: Color,

    // Toolbar (the strip above the tab bar).
    pub toolbar_bg: Color,
    pub toolbar_border: Color,
    pub toolbar_text: Color,
    pub toolbar_active_text: Color,
    pub toolbar_disabled: Color,
    pub toolbar_hover_bg: Color,
    pub toolbar_active_bg: Color,

    // Sidebar drawer switcher ("ファイル / 目次").
    pub sidebar_tab_bg: Color,
    pub sidebar_tab_active_bg: Color,
    pub sidebar_tab_text: Color,
    pub sidebar_tab_active_text: Color,

    // Overlay scrollbar.
    pub scrollbar_track: Color,
    pub scrollbar_thumb: Color,
    pub scrollbar_thumb_hover: Color,

    // Right-click context menu.
    pub menu_bg: Color,
    pub menu_border: Color,
    pub menu_text: Color,
    pub menu_disabled: Color,
    pub menu_hover_bg: Color,

    // Sidebar / directory tree colors.
    pub sidebar_bg: Color,
    pub sidebar_text: Color,
    pub sidebar_dir: Color,
    pub sidebar_selected_bg: Color,
    pub sidebar_border: Color,
    pub splitter: Color,

    // Search bar colors.
    pub search_bar_bg: Color,
    pub search_bar_text: Color,
    pub search_bar_border: Color,

    // Text selection / search highlights (alpha blended over text).
    pub selection_bg: Color,
    pub search_highlight: Color,
    /// Stronger color for the search match the cursor is currently on.
    pub search_highlight_current: Color,

    /// Base body font size in logical pixels.
    pub base_font_size: f32,
    /// Base body font weight (100..=900, multiples of 100 recommended).
    /// Strong text uses `weight + 300` and headings `weight + 200`, clamped to
    /// 900 so hierarchy survives heavy body weights.
    pub font_weight: u16,
    /// Line height as a multiple of the font size.
    pub line_height_factor: f32,
    /// Font size multipliers for heading levels 1..=6.
    pub heading_scale: [f32; 6],
    /// Vertical gap between adjacent blocks.
    pub block_gap: f32,
    /// Horizontal margin around the content.
    pub margin: f32,
    /// Whether this is the dark theme (selects the syntect token palette).
    pub dark: bool,
}

impl Default for Theme {
    fn default() -> Self {
        Self::light()
    }
}

impl Theme {
    /// GitHub-flavored light theme with a comfortable off-white surface
    /// (`#f6f7f9` instead of blinding pure white).
    pub fn light() -> Self {
        // Shared surface color for panels, sidebar, toolbar, code blocks and
        // table headers: `#eceff3`.
        const SURFACE: Color = Color::rgb(0xec, 0xef, 0xf3);
        Self {
            background: Color::rgb(0xf6, 0xf7, 0xf9),
            text: Color::rgb(0x24, 0x29, 0x2f),
            heading: Color::rgb(0x24, 0x29, 0x2f),
            link: Color::rgb(0x09, 0x69, 0xda),
            code_text: Color::rgb(0x24, 0x29, 0x2f),
            code_bg: SURFACE,
            inline_code_bg: Color::rgba(0x8c, 0x95, 0x9f, 0x38),
            inline_code_fg: Color::rgb(0x24, 0x29, 0x2f),
            code_line_number: Color::rgb(0x8c, 0x95, 0x9f),
            quote_text: Color::rgb(0x57, 0x60, 0x6a),
            quote_bar: Color::rgb(0xc8, 0xd0, 0xda),
            rule: Color::rgb(0xc8, 0xd0, 0xda),
            marker: Color::rgb(0x24, 0x29, 0x2f),
            table_header_bg: SURFACE,
            table_border: Color::rgb(0xc8, 0xd0, 0xda),
            task_checked: Color::rgb(0x09, 0x69, 0xda),
            task_unchecked: Color::rgb(0x6e, 0x77, 0x81),
            kbd_bg: SURFACE,
            kbd_border: Color::rgb(0xc8, 0xd0, 0xda),
            kbd_text: Color::rgb(0x24, 0x29, 0x2f),
            image_bg: SURFACE,
            image_border: Color::rgb(0xc8, 0xd0, 0xda),
            image_text: Color::rgb(0x57, 0x60, 0x6a),
            details_marker: Color::rgb(0x57, 0x60, 0x6a),
            mermaid_node_bg: SURFACE,
            mermaid_node_border: Color::rgb(0xc8, 0xd0, 0xda),
            mermaid_node_text: Color::rgb(0x24, 0x29, 0x2f),
            mermaid_edge: Color::rgb(0x57, 0x60, 0x6a),
            mermaid_edge_label: Color::rgb(0x57, 0x60, 0x6a),
            mermaid_title: Color::rgb(0x24, 0x29, 0x2f),
            mermaid_cluster_bg: Color::rgba(0xec, 0xef, 0xf3, 0x99),
            mermaid_cluster_border: Color::rgb(0xc8, 0xd0, 0xda),
            mermaid_note_bg: Color::rgb(0xff, 0xf8, 0xc5),
            mermaid_note_border: Color::rgb(0xd4, 0xa7, 0x2c),
            mermaid_grid: Color::rgb(0xe1, 0xe5, 0xeb),
            mermaid_palette: [
                Color::rgb(0x54, 0xae, 0xff),
                Color::rgb(0x3f, 0xb9, 0x50),
                Color::rgb(0xab, 0x7d, 0xf8),
                Color::rgb(0xf0, 0x88, 0x3e),
                Color::rgb(0xcf, 0x22, 0x2e),
                Color::rgb(0x39, 0xc5, 0xcf),
            ],
            alert_note: Color::rgb(0x09, 0x69, 0xda),
            alert_tip: Color::rgb(0x1a, 0x7f, 0x37),
            alert_important: Color::rgb(0x82, 0x50, 0xdf),
            alert_warning: Color::rgb(0x9a, 0x67, 0x00),
            alert_caution: Color::rgb(0xcf, 0x22, 0x2e),
            tab_bar_bg: Color::rgb(0xe1, 0xe5, 0xeb),
            tab_active_bg: Color::rgb(0xf6, 0xf7, 0xf9),
            tab_inactive_bg: Color::rgb(0xd8, 0xdd, 0xe5),
            tab_text: Color::rgb(0x57, 0x60, 0x6a),
            tab_active_text: Color::rgb(0x24, 0x29, 0x2f),
            tab_border: Color::rgb(0xb5, 0xbe, 0xca),
            tab_close: Color::rgb(0x57, 0x60, 0x6a),
            tab_updated: Color::rgb(0x09, 0x69, 0xda),
            tab_error: Color::rgb(0xcf, 0x22, 0x2e),
            toolbar_bg: SURFACE,
            toolbar_border: Color::rgb(0xb5, 0xbe, 0xca),
            toolbar_text: Color::rgb(0x24, 0x29, 0x2f),
            toolbar_active_text: Color::rgb(0x09, 0x69, 0xda),
            toolbar_disabled: Color::rgb(0x8c, 0x95, 0x9f),
            toolbar_hover_bg: Color::rgb(0xdd, 0xe2, 0xe9),
            toolbar_active_bg: Color::rgba(0x09, 0x69, 0xda, 0x26),
            sidebar_tab_bg: Color::rgb(0xe1, 0xe5, 0xeb),
            sidebar_tab_active_bg: SURFACE,
            sidebar_tab_text: Color::rgb(0x57, 0x60, 0x6a),
            sidebar_tab_active_text: Color::rgb(0x24, 0x29, 0x2f),
            scrollbar_track: Color::rgba(0x6e, 0x77, 0x81, 0x22),
            scrollbar_thumb: Color::rgba(0x6e, 0x77, 0x81, 0x77),
            scrollbar_thumb_hover: Color::rgba(0x57, 0x60, 0x6a, 0xbb),
            menu_bg: Color::rgb(0xf6, 0xf7, 0xf9),
            menu_border: Color::rgb(0xb5, 0xbe, 0xca),
            menu_text: Color::rgb(0x24, 0x29, 0x2f),
            menu_disabled: Color::rgb(0x8c, 0x95, 0x9f),
            menu_hover_bg: Color::rgb(0xe4, 0xe8, 0xef),
            sidebar_bg: SURFACE,
            sidebar_text: Color::rgb(0x24, 0x29, 0x2f),
            sidebar_dir: Color::rgb(0x57, 0x60, 0x6a),
            sidebar_selected_bg: Color::rgba(0x09, 0x69, 0xda, 0x26),
            sidebar_border: Color::rgb(0xb5, 0xbe, 0xca),
            splitter: Color::rgb(0xb5, 0xbe, 0xca),
            search_bar_bg: SURFACE,
            search_bar_text: Color::rgb(0x24, 0x29, 0x2f),
            search_bar_border: Color::rgb(0xb5, 0xbe, 0xca),
            selection_bg: Color::rgba(0x54, 0xae, 0xff, 0x5a),
            search_highlight: Color::rgba(0xff, 0xd5, 0x00, 0x8c),
            search_highlight_current: Color::rgba(0xff, 0x96, 0x00, 0xd0),
            base_font_size: 16.0,
            font_weight: 400,
            line_height_factor: 1.5,
            heading_scale: [2.0, 1.5, 1.25, 1.0, 0.875, 0.85],
            block_gap: 8.0,
            margin: 24.0,
            dark: false,
        }
    }

    /// GitHub-flavored dark theme.
    pub fn dark() -> Self {
        Self {
            background: Color::rgb(0x0d, 0x11, 0x17),
            text: Color::rgb(0xe6, 0xed, 0xf3),
            heading: Color::rgb(0xe6, 0xed, 0xf3),
            link: Color::rgb(0x2f, 0x81, 0xf7),
            code_text: Color::rgb(0xe6, 0xed, 0xf3),
            code_bg: Color::rgb(0x16, 0x1b, 0x22),
            inline_code_bg: Color::rgba(0x6e, 0x76, 0x81, 0x66),
            inline_code_fg: Color::rgb(0xe6, 0xed, 0xf3),
            code_line_number: Color::rgb(0x6e, 0x76, 0x81),
            quote_text: Color::rgb(0x8b, 0x94, 0x9e),
            quote_bar: Color::rgb(0x3d, 0x44, 0x4d),
            rule: Color::rgb(0x30, 0x36, 0x3d),
            marker: Color::rgb(0xe6, 0xed, 0xf3),
            table_header_bg: Color::rgb(0x16, 0x1b, 0x22),
            table_border: Color::rgb(0x30, 0x36, 0x3d),
            task_checked: Color::rgb(0x2f, 0x81, 0xf7),
            task_unchecked: Color::rgb(0x8b, 0x94, 0x9e),
            kbd_bg: Color::rgb(0x16, 0x1b, 0x22),
            kbd_border: Color::rgb(0x30, 0x36, 0x3d),
            kbd_text: Color::rgb(0xe6, 0xed, 0xf3),
            image_bg: Color::rgb(0x16, 0x1b, 0x22),
            image_border: Color::rgb(0x30, 0x36, 0x3d),
            image_text: Color::rgb(0x8b, 0x94, 0x9e),
            details_marker: Color::rgb(0x8b, 0x94, 0x9e),
            mermaid_node_bg: Color::rgb(0x21, 0x26, 0x2d),
            mermaid_node_border: Color::rgb(0x30, 0x36, 0x3d),
            mermaid_node_text: Color::rgb(0xe6, 0xed, 0xf3),
            mermaid_edge: Color::rgb(0x8b, 0x94, 0x9e),
            mermaid_edge_label: Color::rgb(0x8b, 0x94, 0x9e),
            mermaid_title: Color::rgb(0xe6, 0xed, 0xf3),
            mermaid_cluster_bg: Color::rgba(0x16, 0x1b, 0x22, 0x99),
            mermaid_cluster_border: Color::rgb(0x30, 0x36, 0x3d),
            mermaid_note_bg: Color::rgba(0xd2, 0x99, 0x22, 0x33),
            mermaid_note_border: Color::rgb(0xd2, 0x99, 0x22),
            mermaid_grid: Color::rgb(0x21, 0x26, 0x2d),
            mermaid_palette: [
                Color::rgb(0x38, 0x8b, 0xfd),
                Color::rgb(0x3f, 0xb9, 0x50),
                Color::rgb(0xab, 0x7d, 0xf8),
                Color::rgb(0xf0, 0x88, 0x3e),
                Color::rgb(0xf8, 0x51, 0x49),
                Color::rgb(0x39, 0xc5, 0xcf),
            ],
            alert_note: Color::rgb(0x44, 0x93, 0xf8),
            alert_tip: Color::rgb(0x3f, 0xb9, 0x50),
            alert_important: Color::rgb(0xab, 0x7d, 0xf8),
            alert_warning: Color::rgb(0xd2, 0x99, 0x22),
            alert_caution: Color::rgb(0xf8, 0x51, 0x49),
            tab_bar_bg: Color::rgb(0x16, 0x1b, 0x22),
            tab_active_bg: Color::rgb(0x0d, 0x11, 0x17),
            tab_inactive_bg: Color::rgb(0x21, 0x26, 0x2d),
            tab_text: Color::rgb(0x8b, 0x94, 0x9e),
            tab_active_text: Color::rgb(0xe6, 0xed, 0xf3),
            tab_border: Color::rgb(0x4b, 0x55, 0x63),
            tab_close: Color::rgb(0x8b, 0x94, 0x9e),
            tab_updated: Color::rgb(0x2f, 0x81, 0xf7),
            tab_error: Color::rgb(0xf8, 0x51, 0x49),
            toolbar_bg: Color::rgb(0x16, 0x1b, 0x22),
            toolbar_border: Color::rgb(0x4b, 0x55, 0x63),
            toolbar_text: Color::rgb(0xe6, 0xed, 0xf3),
            toolbar_active_text: Color::rgb(0x44, 0x93, 0xf8),
            toolbar_disabled: Color::rgb(0x6e, 0x76, 0x81),
            toolbar_hover_bg: Color::rgb(0x21, 0x26, 0x2d),
            toolbar_active_bg: Color::rgba(0x38, 0x8b, 0xfd, 0x33),
            sidebar_tab_bg: Color::rgb(0x16, 0x1b, 0x22),
            sidebar_tab_active_bg: Color::rgb(0x01, 0x04, 0x09),
            sidebar_tab_text: Color::rgb(0x8b, 0x94, 0x9e),
            sidebar_tab_active_text: Color::rgb(0xe6, 0xed, 0xf3),
            scrollbar_track: Color::rgba(0x8b, 0x94, 0x9e, 0x33),
            scrollbar_thumb: Color::rgba(0x8b, 0x94, 0x9e, 0x88),
            scrollbar_thumb_hover: Color::rgba(0x8b, 0x94, 0x9e, 0xcc),
            menu_bg: Color::rgb(0x16, 0x1b, 0x22),
            menu_border: Color::rgb(0x4b, 0x55, 0x63),
            menu_text: Color::rgb(0xe6, 0xed, 0xf3),
            menu_disabled: Color::rgb(0x6e, 0x76, 0x81),
            menu_hover_bg: Color::rgb(0x21, 0x26, 0x2d),
            sidebar_bg: Color::rgb(0x01, 0x04, 0x09),
            sidebar_text: Color::rgb(0xe6, 0xed, 0xf3),
            sidebar_dir: Color::rgb(0x8b, 0x94, 0x9e),
            sidebar_selected_bg: Color::rgba(0x38, 0x8b, 0xfd, 0x3c),
            sidebar_border: Color::rgb(0x4b, 0x55, 0x63),
            splitter: Color::rgb(0x4b, 0x55, 0x63),
            search_bar_bg: Color::rgb(0x16, 0x1b, 0x22),
            search_bar_text: Color::rgb(0xe6, 0xed, 0xf3),
            search_bar_border: Color::rgb(0x4b, 0x55, 0x63),
            selection_bg: Color::rgba(0x38, 0x8b, 0xfd, 0x50),
            search_highlight: Color::rgba(0xbb, 0x80, 0x09, 0x8c),
            search_highlight_current: Color::rgba(0xf0, 0x88, 0x3e, 0xd0),
            base_font_size: 16.0,
            font_weight: 400,
            line_height_factor: 1.5,
            heading_scale: [2.0, 1.5, 1.25, 1.0, 0.875, 0.85],
            block_gap: 8.0,
            margin: 24.0,
            dark: true,
        }
    }

    /// Theme for an explicit light/dark choice.
    pub fn for_dark(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }

    /// Font size for the given heading level (1..=6).
    pub fn heading_font_size(&self, level: u8) -> f32 {
        let idx = (level.clamp(1, 6) - 1) as usize;
        self.base_font_size * self.heading_scale[idx]
    }

    /// Line height for a given font size.
    pub fn line_height_for(&self, font_size: f32) -> f32 {
        font_size * self.line_height_factor
    }

    /// Accent color for a GitHub alert (the quote bar and title text).
    pub fn alert_color(&self, kind: AlertKind) -> Color {
        match kind {
            AlertKind::Plain => self.quote_bar,
            AlertKind::Note => self.alert_note,
            AlertKind::Tip => self.alert_tip,
            AlertKind::Important => self.alert_important,
            AlertKind::Warning => self.alert_warning,
            AlertKind::Caution => self.alert_caution,
        }
    }

    /// Faint background tint for a GitHub alert.
    pub fn alert_bg(&self, kind: AlertKind) -> Color {
        let color = self.alert_color(kind);
        Color::rgba(
            color.r,
            color.g,
            color.b,
            if self.dark { 0x1f } else { 0x12 },
        )
    }

    /// Horizontal padding inside a table cell.
    ///
    /// `base_font_size` is in physical pixels, so the upper bound must allow a
    /// 4× DPI window (the old 16 px cap made tables cramped on high DPI).
    pub fn table_pad_x(&self) -> f32 {
        (self.base_font_size * 0.5).clamp(4.0, 64.0)
    }

    /// Vertical padding inside a table cell.
    pub fn table_pad_y(&self) -> f32 {
        (self.base_font_size * 0.22).clamp(2.0, 32.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_and_dark_are_distinct_but_share_metrics() {
        let light = Theme::light();
        let dark = Theme::dark();
        assert_ne!(light.background, dark.background);
        assert_eq!(light.base_font_size, dark.base_font_size);
        assert_eq!(light.margin, dark.margin);
        assert_eq!(Theme::for_dark(true).background, dark.background);
        assert_eq!(Theme::for_dark(false).background, light.background);
    }

    #[test]
    fn highlights_are_semi_transparent() {
        let light = Theme::light();
        assert!(light.selection_bg.a < 255);
        assert!(Theme::dark().search_highlight.a < 255);
        assert!(light.search_highlight_current.a > light.search_highlight.a);
    }

    #[test]
    fn phase6b_colors_are_defined_for_both_themes() {
        for theme in [Theme::light(), Theme::dark()] {
            assert_ne!(theme.toolbar_bg, theme.background);
            assert_ne!(theme.toolbar_text, theme.toolbar_disabled);
            assert_ne!(theme.toolbar_hover_bg, theme.toolbar_bg);
            assert_ne!(theme.sidebar_tab_bg, theme.sidebar_tab_active_bg);
            assert_ne!(theme.sidebar_tab_text, theme.sidebar_tab_active_text);
            assert!(theme.scrollbar_track.a < theme.scrollbar_thumb.a);
            assert!(theme.scrollbar_thumb.a < theme.scrollbar_thumb_hover.a);
            assert_ne!(theme.menu_bg, theme.sidebar_bg);
            assert_ne!(theme.menu_border, theme.menu_bg);
            assert_ne!(theme.menu_text, theme.menu_disabled);
            assert_ne!(theme.menu_hover_bg, theme.menu_bg);
        }
        assert_ne!(Theme::light().toolbar_bg, Theme::dark().toolbar_bg);
        assert_ne!(Theme::light().menu_bg, Theme::dark().menu_bg);
    }

    #[test]
    fn ui_borders_are_visible_against_their_surfaces() {
        fn channel_distance(a: Color, b: Color) -> u32 {
            let dr = (a.r as i32 - b.r as i32).unsigned_abs();
            let dg = (a.g as i32 - b.g as i32).unsigned_abs();
            let db = (a.b as i32 - b.b as i32).unsigned_abs();
            dr.max(dg).max(db)
        }
        for theme in [Theme::light(), Theme::dark()] {
            let pairs = [
                ("toolbar", theme.toolbar_border, theme.toolbar_bg),
                ("tab", theme.tab_border, theme.tab_bar_bg),
                ("sidebar", theme.sidebar_border, theme.sidebar_bg),
                ("search", theme.search_bar_border, theme.search_bar_bg),
                ("menu", theme.menu_border, theme.menu_bg),
                ("splitter", theme.splitter, theme.sidebar_bg),
            ];
            for (name, border, surface) in pairs {
                let distance = channel_distance(border, surface);
                assert!(
                    distance >= 40,
                    "{name} border is too close to its surface: {distance}"
                );
            }
        }
    }

    #[test]
    fn light_theme_uses_the_comfortable_off_white_palette() {
        let light = Theme::light();
        let rgb = |c: Color| (c.r, c.g, c.b);
        assert_eq!(rgb(light.background), (0xf6, 0xf7, 0xf9));
        // The old pure-white background must not come back.
        assert_ne!(rgb(light.background), (0xff, 0xff, 0xff));
        for (name, color) in [
            ("toolbar_bg", light.toolbar_bg),
            ("sidebar_bg", light.sidebar_bg),
            ("search_bar_bg", light.search_bar_bg),
            ("sidebar_tab_active_bg", light.sidebar_tab_active_bg),
            ("code_bg", light.code_bg),
            ("table_header_bg", light.table_header_bg),
        ] {
            assert_eq!(rgb(color), (0xec, 0xef, 0xf3), "{name}");
        }
        assert_eq!(rgb(light.menu_bg), (0xf6, 0xf7, 0xf9));
        assert_eq!(rgb(light.toolbar_hover_bg), (0xdd, 0xe2, 0xe9));
        assert_eq!(rgb(light.menu_hover_bg), (0xe4, 0xe8, 0xef));
        assert_eq!(rgb(light.tab_bar_bg), (0xe1, 0xe5, 0xeb));
        assert_eq!(rgb(light.tab_active_bg), (0xf6, 0xf7, 0xf9));
        assert_eq!(rgb(light.tab_inactive_bg), (0xd8, 0xdd, 0xe5));
        assert_eq!(rgb(light.sidebar_tab_bg), (0xe1, 0xe5, 0xeb));
        for (name, color) in [
            ("rule", light.rule),
            ("table_border", light.table_border),
            ("quote_bar", light.quote_bar),
        ] {
            assert_eq!(rgb(color), (0xc8, 0xd0, 0xda), "{name}");
        }
        for (name, color) in [
            ("toolbar_border", light.toolbar_border),
            ("tab_border", light.tab_border),
            ("sidebar_border", light.sidebar_border),
            ("splitter", light.splitter),
            ("search_bar_border", light.search_bar_border),
            ("menu_border", light.menu_border),
        ] {
            assert_eq!(rgb(color), (0xb5, 0xbe, 0xca), "{name}");
        }
        for (name, color) in [
            ("text", light.text),
            ("heading", light.heading),
            ("sidebar_text", light.sidebar_text),
            ("tab_active_text", light.tab_active_text),
            ("menu_text", light.menu_text),
            ("code_text", light.code_text),
            ("inline_code_fg", light.inline_code_fg),
        ] {
            assert_eq!(rgb(color), (0x24, 0x29, 0x2f), "{name}");
        }
        for (name, color) in [
            ("quote_text", light.quote_text),
            ("sidebar_dir", light.sidebar_dir),
            ("tab_text", light.tab_text),
            ("tab_close", light.tab_close),
        ] {
            assert_eq!(rgb(color), (0x57, 0x60, 0x6a), "{name}");
        }
        assert_eq!(rgb(light.link), (0x09, 0x69, 0xda));
        assert_eq!(rgb(light.tab_updated), (0x09, 0x69, 0xda));
        assert_eq!(
            (
                light.inline_code_bg.r,
                light.inline_code_bg.g,
                light.inline_code_bg.b,
                light.inline_code_bg.a
            ),
            (0x8c, 0x95, 0x9f, 0x38)
        );
    }

    #[test]
    fn light_theme_text_contrast_stays_readable() {
        fn luminance(color: Color) -> f32 {
            fn channel(value: u8) -> f32 {
                let value = value as f32 / 255.0;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            }
            0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b)
        }
        fn contrast(a: Color, b: Color) -> f32 {
            let (la, lb) = (luminance(a), luminance(b));
            let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
            (hi + 0.05) / (lo + 0.05)
        }
        let theme = Theme::light();
        assert!(contrast(theme.text, theme.background) >= 7.0);
        assert!(contrast(theme.text, theme.toolbar_bg) >= 7.0);
        assert!(contrast(theme.quote_text, theme.background) >= 4.5);
        assert!(contrast(theme.quote_text, theme.sidebar_bg) >= 4.5);
        assert!(contrast(theme.link, theme.background) >= 4.5);
        assert!(contrast(theme.menu_text, theme.menu_bg) >= 7.0);
    }

    #[test]
    fn phase3b_colors_are_defined_for_both_themes() {
        for theme in [Theme::light(), Theme::dark()] {
            assert!(theme.inline_code_bg.a < 255);
            assert_ne!(theme.table_header_bg, theme.background);
            assert_ne!(theme.table_border, theme.background);
            assert_ne!(theme.task_checked, theme.task_unchecked);
            let alerts = [
                AlertKind::Note,
                AlertKind::Tip,
                AlertKind::Important,
                AlertKind::Warning,
                AlertKind::Caution,
            ];
            let colors: std::collections::HashSet<_> = alerts
                .iter()
                .map(|kind| {
                    let c = theme.alert_color(*kind);
                    (c.r, c.g, c.b)
                })
                .collect();
            assert_eq!(colors.len(), alerts.len());
            for kind in alerts {
                assert!(theme.alert_bg(kind).a < 255);
            }
        }
        assert_ne!(Theme::light().alert_note, Theme::dark().alert_note);
    }
}
