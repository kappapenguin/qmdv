//! Color palette and typography metrics for rendering.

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
    pub quote_text: Color,
    pub quote_bar: Color,
    pub rule: Color,
    pub marker: Color,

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

    /// Base body font size in logical pixels.
    pub base_font_size: f32,
    /// Line height as a multiple of the font size.
    pub line_height_factor: f32,
    /// Font size multipliers for heading levels 1..=6.
    pub heading_scale: [f32; 6],
    /// Vertical gap between adjacent blocks.
    pub block_gap: f32,
    /// Horizontal margin around the content.
    pub margin: f32,
}

impl Default for Theme {
    fn default() -> Self {
        Self::light()
    }
}

impl Theme {
    /// GitHub-flavored light theme.
    pub fn light() -> Self {
        Self {
            background: Color::rgb(0xff, 0xff, 0xff),
            text: Color::rgb(0x1f, 0x23, 0x28),
            heading: Color::rgb(0x1f, 0x23, 0x28),
            link: Color::rgb(0x09, 0x69, 0xda),
            code_text: Color::rgb(0x24, 0x29, 0x2f),
            code_bg: Color::rgb(0xf6, 0xf8, 0xfa),
            quote_text: Color::rgb(0x57, 0x60, 0x6a),
            quote_bar: Color::rgb(0xd0, 0xd7, 0xde),
            rule: Color::rgb(0xd0, 0xd7, 0xde),
            marker: Color::rgb(0x1f, 0x23, 0x28),
            tab_bar_bg: Color::rgb(0xea, 0xee, 0xf2),
            tab_active_bg: Color::rgb(0xff, 0xff, 0xff),
            tab_inactive_bg: Color::rgb(0xdf, 0xe3, 0xe8),
            tab_text: Color::rgb(0x57, 0x60, 0x6a),
            tab_active_text: Color::rgb(0x1f, 0x23, 0x28),
            tab_border: Color::rgb(0xd0, 0xd7, 0xde),
            tab_close: Color::rgb(0x57, 0x60, 0x6a),
            tab_updated: Color::rgb(0x09, 0x69, 0xda),
            tab_error: Color::rgb(0xcf, 0x22, 0x2e),
            base_font_size: 16.0,
            line_height_factor: 1.5,
            heading_scale: [2.0, 1.5, 1.25, 1.0, 0.875, 0.85],
            block_gap: 8.0,
            margin: 24.0,
        }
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
}
