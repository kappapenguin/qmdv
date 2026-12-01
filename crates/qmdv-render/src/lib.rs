//! qmdv-render: headless-testable layout & drawing engine for qmdv.
//!
//! Turns a parsed [`Document`] into styled visual lines and rasterizes them
//! into offscreen [`tiny_skia::Pixmap`] pixels. This crate is window-free so
//! layout and drawing logic can be regression-tested without a display.
//!
//! [`Fonts`] is intentionally *not* owned by [`Renderer`]: a single font
//! system (and its rasterization cache) is shared by every window/tab, so
//! multi-window support in Phase 2 does not multiply memory usage.

mod draw;
mod fonts;
mod layout;
pub mod tabs;
mod theme;
mod ui;

pub use crate::draw::{draw, Rect, Viewport};
pub use crate::fonts::Fonts;
pub use crate::layout::{
    content_height, layout_lines, Fragment, Glyph, HeightCache, LayoutKey, LeftBar, Line, Marker,
    TextStyle,
};
pub use crate::theme::{Color, Theme};

use qmdv_core::doc::Document;
use tiny_skia::Pixmap;

/// One frame's input: the document slice, viewport metrics and target pixmap.
pub struct Frame<'a> {
    pub doc: &'a Document,
    pub scroll_y: f32,
    /// Viewport width in logical pixels.
    pub width: f32,
    /// Viewport height in logical pixels.
    pub height: f32,
    pub pixmap: &'a mut Pixmap,
    pub theme: &'a Theme,
}

/// A stateful renderer that caches measured block heights across frames so
/// cumulative scroll offsets stay exact.
///
/// Call [`Renderer::reset`] when the document is replaced (new file / tab):
/// measurements are keyed by [`qmdv_core::doc::Block::id`], which is only
/// meaningful within one parsed document.
#[derive(Debug, Default)]
pub struct Renderer {
    heights: HeightCache,
}

impl Renderer {
    pub fn new() -> Self {
        Self {
            heights: HeightCache::new(),
        }
    }

    /// Drop cached layout so a newly-loaded document (or a new font database)
    /// starts fresh.
    pub fn reset(&mut self) {
        self.heights.clear();
    }

    /// Best-known document height (measured blocks where available, estimates
    /// otherwise) for the given viewport width.
    pub fn total_height(&mut self, doc: &Document, width: f32, theme: &Theme) -> f32 {
        self.heights.total_height(doc, width, theme)
    }

    /// Lay out and draw the visible slice of `frame.doc` into `frame.pixmap`.
    ///
    /// Fills the whole pixmap with the background first, so callers that need
    /// window chrome (the tab bar) should draw it *after* this call.
    ///
    /// Returns the best-known total document height.
    pub fn render(&mut self, fonts: &mut Fonts, frame: Frame<'_>) -> f32 {
        self.render_in(fonts, frame, (0.0, 0.0), None)
    }

    /// Like [`Renderer::render`], but places the content at `origin` (device
    /// logical pixels) and optionally clips it to `clip`.
    ///
    /// Used to draw the document body below a tab bar while keeping the
    /// virtual-scroll coordinates relative to the document.
    pub fn render_in(
        &mut self,
        fonts: &mut Fonts,
        frame: Frame<'_>,
        origin: (f32, f32),
        clip: Option<Rect>,
    ) -> f32 {
        let Frame {
            doc,
            scroll_y,
            width,
            height,
            pixmap,
            theme,
        } = frame;
        pixmap.fill(tiny_skia::Color::from_rgba8(
            theme.background.r,
            theme.background.g,
            theme.background.b,
            theme.background.a,
        ));
        let y_range = scroll_y..(scroll_y + height);
        let output =
            layout::layout_with_heights(fonts, doc, &mut self.heights, y_range, width, theme);
        let mut view = Viewport::new(width, height, scroll_y).with_origin(origin.0, origin.1);
        if let Some(rect) = clip {
            view = view.with_clip(rect);
        }
        draw(fonts, &output.lines, pixmap, theme, &view);
        self.heights
            .total_height(doc, width, theme)
            .max(output.total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fonts() -> Option<Fonts> {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        (!fonts.db().is_empty()).then_some(fonts)
    }

    fn non_background_pixels(pixmap: &Pixmap, theme: &Theme) -> usize {
        let bg = theme.background.premultiplied();
        pixmap
            .data()
            .chunks_exact(4)
            .filter(|px| px[0] != bg[0] || px[1] != bg[1] || px[2] != bg[2] || px[3] != bg[3])
            .count()
    }

    fn row(pixmap: &Pixmap, y: u32) -> Vec<u8> {
        let stride = pixmap.width() as usize * 4;
        let start = y as usize * stride;
        pixmap.data()[start..start + stride].to_vec()
    }

    #[test]
    fn renders_something_offscreen() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let doc = Document::parse("```\ncode line\n```\n\n---\n\n# Heading\n");
        let theme = Theme::light();
        let mut renderer = Renderer::new();
        let mut pixmap = Pixmap::new(200, 200).expect("pixmap");
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 200.0,
                height: 200.0,
                pixmap: &mut pixmap,
                theme: &theme,
            },
        );
        assert!(
            non_background_pixels(&pixmap, &theme) > 0,
            "expected non-background pixels to be drawn"
        );
    }

    #[test]
    fn scroll_y_shifts_content_up() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(
            "# Title\n\nfirst\n\nsecond\n\nthird\n\nfourth\n\nfifth\n\nsixth\n\nseventh\n\n\
             eighth\n\nninth\n\ntenth\n",
        );
        let size = 240u32;
        let line_height = theme.line_height_for(theme.base_font_size);
        let shift = (line_height * 2.0).round() as u32;
        assert!(shift > 0 && shift < size);

        let mut renderer = Renderer::new();
        let mut top = Pixmap::new(size, size).expect("pixmap");
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: size as f32,
                height: size as f32,
                pixmap: &mut top,
                theme: &theme,
            },
        );

        let mut scrolled = Pixmap::new(size, size).expect("pixmap");
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: shift as f32,
                width: size as f32,
                height: size as f32,
                pixmap: &mut scrolled,
                theme: &theme,
            },
        );

        // Content must still be visible after scrolling.
        assert!(
            non_background_pixels(&scrolled, &theme) > 0,
            "scrolled frame was blank"
        );

        // Rows must have moved up by exactly `shift` pixels.
        let mut equal = 0;
        let mut compared = 0;
        for y in 0..(size - shift) {
            compared += 1;
            if row(&scrolled, y) == row(&top, y + shift) {
                equal += 1;
            }
        }
        assert!(
            equal + 2 >= compared,
            "scroll offset not applied to drawing ({equal}/{compared} rows matched)"
        );
        assert_ne!(top.data(), scrolled.data(), "scrolled frame is identical");
    }

    #[test]
    fn renders_rich_block_mix() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(
            "- **bold**\n- [link](https://example.com)\n\n1. *em*\n\n\
             > [!WARNING]\n> careful\n\n| a | b |\n| - | - |\n| 1 | 2 |\n",
        );
        let mut renderer = Renderer::new();
        let mut pixmap = Pixmap::new(320, 320).expect("pixmap");
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 320.0,
                height: 320.0,
                pixmap: &mut pixmap,
                theme: &theme,
            },
        );
        assert!(non_background_pixels(&pixmap, &theme) > 0);
    }

    #[test]
    fn layout_produces_lines_for_visible_range() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("# A\n\nparagraph text\n\n## B\n\nmore\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..40.0, 300.0, &theme);
        assert!(!lines.is_empty());
    }

    #[test]
    fn width_change_rebuilds_cache_and_redraws() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(&"word ".repeat(400));
        let mut renderer = Renderer::new();

        let mut narrow = Pixmap::new(200, 200).expect("pixmap");
        let narrow_total = renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 200.0,
                height: 200.0,
                pixmap: &mut narrow,
                theme: &theme,
            },
        );
        let mut wide = Pixmap::new(600, 200).expect("pixmap");
        let wide_total = renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 200.0,
                pixmap: &mut wide,
                theme: &theme,
            },
        );
        assert!(
            wide_total < narrow_total,
            "expected fewer lines at a wider viewport: {wide_total} vs {narrow_total}"
        );
        assert!(non_background_pixels(&wide, &theme) > 0);
    }

    #[test]
    fn render_in_offsets_and_clips_content() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("# Title\n\nbody text\n");
        let mut renderer = Renderer::new();
        let (w, h) = (240u32, 200u32);
        let bar = 40.0;
        let mut pixmap = Pixmap::new(w, h).expect("pixmap");
        renderer.render_in(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: w as f32,
                height: h as f32 - bar,
                pixmap: &mut pixmap,
                theme: &theme,
            },
            (0.0, bar),
            Some(Rect::new(0.0, bar, w as f32, h as f32 - bar)),
        );

        // The tab-bar strip must stay untouched (background).
        let bg = theme.background.premultiplied();
        for y in 0..(bar as u32) {
            let start = (y * w) as usize * 4;
            let strip = &pixmap.data()[start..start + w as usize * 4];
            assert!(
                strip.chunks_exact(4).all(|px| px == bg),
                "row {y} inside the clip-excluded strip was painted"
            );
        }
        // Text must be drawn below the offset.
        assert!(non_background_pixels(&pixmap, &theme) > 0);
    }

    #[test]
    fn total_height_matches_scroll_extent() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("# A\n\nparagraph\n\n- a\n- b\n\n> quote\n");
        let mut renderer = Renderer::new();
        let height = renderer.total_height(&doc, 300.0, &theme);
        assert!(height > 0.0);
        let mut pixmap = Pixmap::new(300, 100).expect("pixmap");
        let rendered = renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 300.0,
                height: 100.0,
                pixmap: &mut pixmap,
                theme: &theme,
            },
        );
        assert!((height - rendered).abs() < 0.01);
    }
}
