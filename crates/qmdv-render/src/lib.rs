//! qmdv-render: headless-testable layout & drawing engine for qmdv.
//!
//! Turns a parsed [`Document`] into styled visual lines and rasterizes them
//! into offscreen [`tiny_skia::Pixmap`] pixels. This crate is window-free so
//! layout and drawing logic can be regression-tested without a display.

mod draw;
mod fonts;
mod layout;
mod theme;

pub use crate::draw::draw;
pub use crate::fonts::Fonts;
pub use crate::layout::{
    content_height, layout_lines, Fragment, Glyph, LeftBar, Line, Marker, TextStyle,
};
pub use crate::theme::{Color, Theme};

use qmdv_core::doc::Document;
use tiny_skia::Pixmap;

/// A stateful renderer that caches measured block heights across frames so
/// cumulative scroll offsets stay exact.
#[derive(Debug)]
pub struct Renderer {
    fonts: Fonts,
    heights: Vec<f32>,
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Renderer {
    pub fn new() -> Self {
        Self {
            fonts: Fonts::new(),
            heights: Vec::new(),
        }
    }

    /// Access the font system (e.g. to trigger a lazy system-font scan).
    pub fn fonts_mut(&mut self) -> &mut Fonts {
        &mut self.fonts
    }

    /// Drop cached layout so a newly-loaded document starts fresh.
    pub fn reset(&mut self) {
        self.heights.clear();
    }

    /// Lay out and draw the visible slice of `doc` into `pixmap`.
    ///
    /// `scroll_y` and `height` are in logical pixels; `width` is the viewport
    /// width in logical pixels.
    pub fn render(
        &mut self,
        doc: &Document,
        scroll_y: f32,
        width: f32,
        height: f32,
        pixmap: &mut Pixmap,
        theme: &Theme,
    ) {
        pixmap.fill(tiny_skia::Color::from_rgba8(
            theme.background.r,
            theme.background.g,
            theme.background.b,
            theme.background.a,
        ));
        let y_range = scroll_y..(scroll_y + height);
        let lines = layout::layout_with_heights(
            &mut self.fonts,
            doc,
            &mut self.heights,
            y_range,
            width,
            theme,
        );
        draw(&mut self.fonts, &lines, pixmap, theme);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skip_if_no_fonts(renderer: &mut Renderer) -> bool {
        renderer.fonts_mut().load_system_fonts();
        renderer.fonts_mut().db().is_empty()
    }

    #[test]
    fn renders_something_offscreen() {
        let doc = Document::parse("```\ncode line\n```\n\n---\n\n# Heading\n");
        let theme = Theme::light();
        let mut renderer = Renderer::new();
        if skip_if_no_fonts(&mut renderer) {
            return; // Minimal environment without any fonts.
        }
        let mut pixmap = Pixmap::new(200, 200).expect("pixmap");
        renderer.render(&doc, 0.0, 200.0, 200.0, &mut pixmap, &theme);

        let bg = theme.background.premultiplied();
        let non_bg = pixmap
            .data()
            .chunks_exact(4)
            .filter(|px| px[0] != bg[0] || px[1] != bg[1] || px[2] != bg[2] || px[3] != bg[3])
            .count();
        assert!(non_bg > 0, "expected non-background pixels to be drawn");
    }

    #[test]
    fn layout_produces_lines_for_visible_range() {
        let doc = Document::parse("# A\n\nparagraph text\n\n## B\n\nmore\n");
        let theme = Theme::light();
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        if fonts.db().is_empty() {
            return; // Minimal environment without any fonts.
        }
        let lines = layout_lines(&mut fonts, &doc, 0.0..40.0, 300.0, &theme);
        assert!(!lines.is_empty());
    }
}
