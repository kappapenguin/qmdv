//! Small UI text helpers (tab titles, buttons) built on the same glyph cache
//! as the document renderer.

use cosmic_text::{Attrs, Buffer, Metrics, Shaping, Wrap};

use crate::canvas::CanvasMut;
use crate::draw::{draw_cached_glyph, Clip};
use crate::fonts::Fonts;
use crate::theme::Color;
use crate::Rect;

/// A single line of UI text with its device-space placement and clip rect.
pub(crate) struct UiText<'a> {
    pub text: &'a str,
    /// Text origin (top-left of the layout box) in device logical pixels.
    pub x: f32,
    pub y: f32,
    pub font_size: f32,
    pub color: Color,
    /// Pixels outside this rectangle are not drawn.
    pub clip: Rect,
}

/// Rough text width without shaping (ASCII ~0.56em, other glyphs ~1em).
pub(crate) fn estimate_text_width(text: &str, font_size: f32) -> f32 {
    let em = text
        .chars()
        .map(|c| if c.is_ascii() { 0.56 } else { 1.0 })
        .sum::<f32>();
    em * font_size
}

/// Shape and draw one line of UI text, clipped to `text.clip`.
pub(crate) fn draw_text(fonts: &mut Fonts, canvas: &mut CanvasMut<'_>, text: UiText<'_>) {
    if text.text.is_empty() || text.clip.width <= 0.0 || text.clip.height <= 0.0 {
        return;
    }
    let line_height = (text.font_size * 1.3).max(1.0);
    let metrics = Metrics::new(text.font_size, line_height);
    let mut buffer = Buffer::new_empty(metrics);
    {
        let font_system = fonts.font_system_mut();
        buffer.set_wrap(font_system, Wrap::None);
        buffer.set_size(
            font_system,
            Some(text.clip.width.max(1.0)),
            Some(line_height),
        );
        buffer.set_text(
            font_system,
            text.text,
            &Attrs::new()
                .color(text.color.to_cosmic())
                .weight(cosmic_text::Weight(400)),
            Shaping::Advanced,
            None,
        );
    }

    let clip = Clip::from_rect(text.clip, canvas);
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let physical = glyph.physical((text.x, text.y + run.line_y), 1.0);
            draw_cached_glyph(
                fonts,
                canvas,
                physical.cache_key,
                physical.x,
                physical.y,
                text.color,
                &clip,
            );
        }
    }
}
