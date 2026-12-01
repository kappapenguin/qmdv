//! LaTeX math rasterization (Pure Rust: parser + layout + cosmic-text + tiny-skia).
//!
//! The layout engine computes the final size synchronously (it only shapes the
//! formula's glyphs, which is cheap), so a formula never shifts the document
//! when its pixels arrive. Rasterized formulas are stored in the shared media
//! LRU ([`SharedImages`]) keyed by `(source hash, raster size, dark)` — the
//! same 10 MB budget as images.

use std::cell::RefCell;
use std::sync::Arc;

use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, Style, Weight, Wrap};
use qmdv_math::{
    layout_with_style, Item, LayoutStyle, MathBox, MathStyle, TextMeasurer, TextMetrics,
};
use tiny_skia::Pixmap;

use crate::draw::{self, Clip, Rect};
use crate::fonts::Fonts;
use crate::image_cache::{DecodedImage, MathKey};
use crate::media::{content_hash, SharedImages};
use crate::theme::Color;

/// Largest raster we accept for one formula (defence against pathological
/// TeX nesting); larger formulas fall back to plain text.
pub const MAX_MATH_RASTER: u32 = 4096;

/// Padding around the rasterized formula (keeps strokes off the edge).
pub const MATH_PAD: f32 = 1.0;

/// A rasterized formula plus the metrics needed to place it on a baseline.
#[derive(Debug, Clone)]
pub struct MathRender {
    pub image: Arc<DecodedImage>,
    /// Formula width in logical pixels (without padding).
    pub width: f32,
    /// Height above the baseline.
    pub height: f32,
    /// Depth below the baseline.
    pub depth: f32,
    /// Padding included on each side of the raster.
    pub pad: f32,
}

impl MathRender {
    pub fn raster_width(&self) -> f32 {
        self.image.width() as f32
    }

    pub fn raster_height(&self) -> f32 {
        self.image.height() as f32
    }
}

/// Text measurer backed by a [`Fonts`] instance.
///
/// `base_px` is the body font size in logical pixels; `measure` shapes at
/// `size_em * base_px` and converts the metrics back to em units.
pub struct CosmicMeasurer<'a> {
    fonts: RefCell<&'a mut Fonts>,
    base_px: f32,
}

impl<'a> CosmicMeasurer<'a> {
    pub fn new(fonts: &'a mut Fonts, base_px: f32) -> Self {
        Self {
            fonts: RefCell::new(fonts),
            base_px: base_px.max(1.0),
        }
    }
}

impl TextMeasurer for CosmicMeasurer<'_> {
    fn measure(&self, text: &str, size_em: f32, style: MathStyle) -> TextMetrics {
        if text.is_empty() {
            return TextMetrics::default();
        }
        let size_px = (size_em * self.base_px).clamp(1.0, 2048.0);
        let fallback = TextMetrics {
            width: text.chars().count() as f32 * 0.5 * size_em,
            height: size_em,
            ascent: size_em * 0.8,
        };
        let mut buffer = Buffer::new_empty(Metrics::new(size_px, size_px * 1.25));
        {
            let fonts = &mut *self.fonts.borrow_mut();
            let font_system = fonts.font_system_mut();
            buffer.set_wrap(font_system, Wrap::None);
            buffer.set_size(font_system, Some(1_000_000.0), None);
            buffer.set_text(
                font_system,
                text,
                &math_attrs(style),
                Shaping::Advanced,
                None,
            );
        }
        let Some(run) = buffer.layout_runs().next() else {
            return fallback;
        };
        TextMetrics {
            width: run.line_w / self.base_px,
            height: run.line_height / self.base_px,
            ascent: run.line_y / self.base_px,
        }
    }
}

fn math_attrs(style: MathStyle) -> Attrs<'static> {
    let mut attrs = Attrs::new();
    if style.is_bold() {
        attrs = attrs.weight(Weight::BOLD);
    }
    if style.is_italic() {
        attrs = attrs.style(Style::Italic);
    }
    if style == MathStyle::Text {
        attrs = attrs.family(Family::SansSerif);
    }
    attrs
}

/// Parse, lay out and rasterize one formula.
///
/// `images` enables the shared LRU: cache hits skip both the layout and the
/// rasterization. Errors are returned as strings so the caller can fall back to
/// showing the raw TeX (never panic).
pub fn render_math(
    fonts: &mut Fonts,
    images: Option<&SharedImages>,
    tex: &str,
    display: bool,
    dark: bool,
    base_px: f32,
    color: Color,
) -> Result<MathRender, String> {
    let expr = qmdv_math::parse(tex).map_err(|error| error.to_string())?;
    let style = if display {
        LayoutStyle::Display
    } else {
        LayoutStyle::Inline
    };
    let base_px = base_px.clamp(1.0, 512.0);
    let boxed = {
        let measurer = CosmicMeasurer::new(fonts, base_px);
        layout_with_style(&expr, &measurer, base_px, style)
    };
    if !boxed.width.is_finite()
        || !boxed.height.is_finite()
        || !boxed.depth.is_finite()
        || boxed.width < 0.0
        || boxed.height < 0.0
        || boxed.depth < 0.0
    {
        return Err("数式のレイアウト結果が不正です".to_owned());
    }

    let raster_width = (boxed.width.ceil() as u32).saturating_add(2 * MATH_PAD as u32);
    let raster_height =
        ((boxed.height + boxed.depth).ceil() as u32).saturating_add(2 * MATH_PAD as u32);
    if raster_width == 0
        || raster_height == 0
        || raster_width > MAX_MATH_RASTER
        || raster_height > MAX_MATH_RASTER
    {
        return Err("数式が大きすぎます".to_owned());
    }

    let key = MathKey {
        source_hash: content_hash(&[tex.as_bytes(), &[u8::from(display)]]),
        width: raster_width,
        height: raster_height,
        dark,
    };
    if let Some(shared) = images {
        if let Some(image) = shared.cached_math(&key) {
            return Ok(MathRender {
                image,
                width: boxed.width,
                height: boxed.height,
                depth: boxed.depth,
                pad: MATH_PAD,
            });
        }
    }

    let baseline = MATH_PAD.ceil() + boxed.height;
    let mut pixmap = Pixmap::new(raster_width, raster_height)
        .ok_or_else(|| "数式の描画領域を確保できません".to_owned())?;
    let clip = Clip::from_rect(
        Rect::new(0.0, 0.0, raster_width as f32, raster_height as f32),
        &pixmap,
    );
    draw_items(
        fonts,
        &mut pixmap,
        &boxed.items,
        MATH_PAD.ceil(),
        baseline,
        color,
        &clip,
    );
    let pixels = unpremultiply(pixmap.take());
    let image = Arc::new(
        DecodedImage::new(raster_width, raster_height, pixels)
            .ok_or_else(|| "数式のラスタサイズが不正です".to_owned())?,
    );
    if let Some(shared) = images {
        shared.insert_math(key, image.clone());
    }
    Ok(MathRender {
        image,
        width: boxed.width,
        height: boxed.height,
        depth: boxed.depth,
        pad: MATH_PAD,
    })
}

fn draw_items(
    fonts: &mut Fonts,
    pixmap: &mut Pixmap,
    items: &[Item],
    ox: f32,
    oy: f32,
    color: Color,
    clip: &Clip,
) {
    for item in items {
        match item {
            Item::Text {
                x,
                y,
                text,
                size,
                style,
            } => draw_text(
                fonts,
                pixmap,
                text,
                ox + x,
                oy + y,
                *size,
                *style,
                color,
                clip,
            ),
            Item::Rule { x, y, w, h } => {
                draw::fill_rect(pixmap, ox + x, oy + y, *w, *h, color, clip);
            }
            Item::Line {
                x1,
                y1,
                x2,
                y2,
                thickness,
            } => draw_line(
                pixmap,
                ox + x1,
                oy + y1,
                ox + x2,
                oy + y2,
                *thickness,
                color,
                clip,
            ),
            Item::Group { x, y, child } => {
                draw_items(fonts, pixmap, &child.items, ox + x, oy + y, color, clip);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    fonts: &mut Fonts,
    pixmap: &mut Pixmap,
    text: &str,
    x: f32,
    baseline: f32,
    size: f32,
    style: MathStyle,
    color: Color,
    clip: &Clip,
) {
    if text.is_empty() {
        return;
    }
    let size = size.clamp(1.0, 2048.0);
    let mut buffer = Buffer::new_empty(Metrics::new(size, size * 1.25));
    {
        let font_system = fonts.font_system_mut();
        buffer.set_wrap(font_system, Wrap::None);
        buffer.set_size(font_system, Some(1_000_000.0), None);
        buffer.set_text(
            font_system,
            text,
            &math_attrs(style),
            Shaping::Advanced,
            None,
        );
    }
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let physical = glyph.physical((x, baseline), 1.0);
            draw::draw_cached_glyph(
                fonts,
                pixmap,
                physical.cache_key,
                physical.x,
                physical.y,
                color,
                clip,
            );
        }
    }
}

/// Rasterize a line segment by stamping small squares along it.
#[allow(clippy::too_many_arguments)]
fn draw_line(
    pixmap: &mut Pixmap,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    thickness: f32,
    color: Color,
    clip: &Clip,
) {
    let thickness = thickness.max(1.0);
    let dx = x2 - x1;
    let dy = y2 - y1;
    let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as i32;
    let half = thickness * 0.5;
    for step in 0..=steps {
        let t = step as f32 / steps as f32;
        let x = x1 + dx * t - half;
        let y = y1 + dy * t - half;
        draw::fill_rect(pixmap, x, y, thickness, thickness, color, clip);
    }
}

/// Convert tiny-skia's premultiplied output to straight RGBA.
fn unpremultiply(mut pixels: Vec<u8>) -> Vec<u8> {
    for chunk in pixels.chunks_exact_mut(4) {
        let alpha = chunk[3] as u32;
        if alpha == 0 {
            chunk[0] = 0;
            chunk[1] = 0;
            chunk[2] = 0;
        } else if alpha < 255 {
            for channel in &mut chunk[..3] {
                *channel = (u32::from(*channel) * 255)
                    .checked_div(alpha)
                    .unwrap_or(0)
                    .min(255) as u8;
            }
        }
    }
    pixels
}

/// Lay out a formula without rasterizing (used by height estimates / tests).
pub fn layout_math_box(
    fonts: &mut Fonts,
    tex: &str,
    display: bool,
    base_px: f32,
) -> Result<MathBox, String> {
    let expr = qmdv_math::parse(tex).map_err(|error| error.to_string())?;
    let measurer = CosmicMeasurer::new(fonts, base_px);
    Ok(layout_with_style(
        &expr,
        &measurer,
        base_px,
        if display {
            LayoutStyle::Display
        } else {
            LayoutStyle::Inline
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    fn fonts() -> Option<Fonts> {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        (!fonts.db().is_empty()).then_some(fonts)
    }

    fn non_transparent(pixels: &[u8]) -> usize {
        pixels.chunks_exact(4).filter(|pixel| pixel[3] > 0).count()
    }

    #[test]
    fn rasterizes_greek_fractions_and_scripts() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        for tex in [
            r"e^{i\pi} + 1 = 0",
            r"\frac{1}{2}",
            r"\sqrt{x^2 + y^2}",
            r"\sum_{i=0}^{n} i^2",
            r"\int_0^1 x\,dx",
            r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}",
            r"\left( \frac{a}{b} \right)",
        ] {
            let rendered = render_math(
                &mut fonts,
                None,
                tex,
                true,
                theme.dark,
                theme.base_font_size,
                theme.text,
            )
            .unwrap_or_else(|error| panic!("{tex}: {error}"));
            assert!(rendered.image.width() > 0 && rendered.image.height() > 0);
            assert!(
                non_transparent(rendered.image.pixels()) > 0,
                "no pixels for {tex}"
            );
            assert!(rendered.width > 0.0 && rendered.height > 0.0);
        }
    }

    #[test]
    fn formulas_are_cached_in_the_shared_lru() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let shared = SharedImages::default();
        let first = render_math(
            &mut fonts,
            Some(&shared),
            r"\frac{a}{b}",
            true,
            theme.dark,
            theme.base_font_size,
            theme.text,
        )
        .expect("first render");
        assert_eq!(shared.cached_media_count(), 1);
        let second = render_math(
            &mut fonts,
            Some(&shared),
            r"\frac{a}{b}",
            true,
            theme.dark,
            theme.base_font_size,
            theme.text,
        )
        .expect("cached render");
        assert!(Arc::ptr_eq(&first.image, &second.image), "cache not reused");
        assert_eq!(shared.cached_media_count(), 1);
        // A different display size yields a different cache entry.
        let scaled = render_math(
            &mut fonts,
            Some(&shared),
            r"\frac{a}{b}",
            true,
            theme.dark,
            theme.base_font_size * 2.0,
            theme.text,
        )
        .expect("scaled render");
        assert!(scaled.image.width() > first.image.width());
        assert_eq!(shared.cached_media_count(), 2);
    }

    #[test]
    fn invalid_tex_returns_an_error_instead_of_panicking() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        assert!(render_math(
            &mut fonts,
            None,
            r"\frac{1}{",
            true,
            theme.dark,
            theme.base_font_size,
            theme.text,
        )
        .is_err());
        // Unknown commands are shown safely.
        assert!(render_math(
            &mut fonts,
            None,
            r"\unknowncmd{x}",
            false,
            theme.dark,
            theme.base_font_size,
            theme.text,
        )
        .is_ok());
    }

    #[test]
    fn measurer_reports_em_metrics() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let measurer = CosmicMeasurer::new(&mut fonts, 16.0);
        let metrics = measurer.measure("x", 1.0, MathStyle::Normal);
        assert!(metrics.width > 0.0);
        assert!(metrics.height >= metrics.ascent);
        assert!(metrics.width < 2.0, "unexpected em width {}", metrics.width);
    }
}
