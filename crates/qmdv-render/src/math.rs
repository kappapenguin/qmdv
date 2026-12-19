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
use image::ImageDecoder as _;
use qmdv_math::{
    Item, LayoutStyle, MathBox, MathStyle, TextMeasurer, TextMetrics, layout_with_style,
};
use tiny_skia::Pixmap;

use crate::draw::{self, Clip, Rect};
use crate::fonts::Fonts;
use crate::image_cache::{DecodedImage, MathKey};
use crate::media::{SharedImages, content_hash};
use crate::theme::Color;

/// Largest raster we accept for one formula (defence against pathological
/// TeX nesting); larger formulas fall back to plain text.
pub const MAX_MATH_RASTER: u32 = 4096;

/// Largest side of a KaTeX PNG accepted from the WebView (Phase 4c).
pub const MAX_KATEX_RASTER: u32 = 4096;

/// Largest pixel count accepted for one KaTeX PNG (2 MP = 8 MB RGBA, which
/// still fits the shared 10 MB media LRU).
pub const MAX_KATEX_PIXELS: u32 = 2_000_000;

/// Largest pixel count accepted for one Pure Rust formula raster (2 MP).
pub const MAX_MATH_PIXELS: u64 = 2_000_000;

/// Largest base64 payload accepted from the WebView (defence against a
/// runaway render; a 2 MP PNG is well below this).
pub const MAX_KATEX_BASE64: usize = 12 * 1024 * 1024;

/// Padding around the rasterized formula (keeps strokes off the edge).
pub const MATH_PAD: f32 = 1.0;

/// Cache key of the KaTeX raster produced by the bundled KaTeX engine inside
/// the OS WebView (`qmdv-app`).
///
/// `width`/`height` are the *reserved box* (the Pure Rust layout's raster size
/// in logical pixels), not the PNG's pixel size: the layout needs to look the
/// entry up before the WebView has reported the HiDPI canvas size. The hash is
/// domain-separated from [`render_math`]'s key, so the two engines never
/// collide in the shared 10 MB LRU.
pub fn web_math_key(
    tex: &str,
    display: bool,
    font_px: f32,
    width: u32,
    height: u32,
    dark: bool,
) -> MathKey {
    let font_tenths = if font_px.is_finite() {
        (font_px.clamp(0.1, 4096.0) * 10.0).round() as u32
    } else {
        0
    };
    MathKey {
        source_hash: content_hash(&[
            tex.as_bytes(),
            &[u8::from(display)],
            &font_tenths.to_le_bytes(),
            b"qmdv-katex-v1",
        ]),
        width,
        height,
        dark,
    }
}

/// A request for the app's shared WebView renderer (KaTeX → PNG).
#[derive(Debug, Clone, PartialEq)]
pub struct MathRequest {
    /// Cache key the resulting PNG raster must be stored under.
    pub key: MathKey,
    pub tex: String,
    pub display: bool,
    /// Font size in logical pixels used for the formula's text.
    pub font_px: f32,
    /// Widest the rendered formula may become (the reserved box width).
    pub max_width: f32,
    /// Reserved raster box in logical pixels (the Pure Rust layout's size).
    pub width: u32,
    pub height: u32,
    /// Text color the formula must be painted with.
    pub color: Color,
    pub dark: bool,
}

/// Decode a standard (padded) base64 string.
///
/// Kept here so the PNG IPC path is testable without a WebView and no extra
/// dependency is needed. Whitespace is ignored; any other invalid character is
/// rejected.
pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    let mut padding = false;
    for byte in input.bytes() {
        if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
            continue;
        }
        if byte == b'=' {
            padding = true;
            continue;
        }
        if padding {
            return Err("base64 のパディング位置が不正です".to_owned());
        }
        let value = match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a') + 26,
            b'0'..=b'9' => u32::from(byte - b'0') + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("base64 に不正な文字があります".to_owned()),
        };
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1u32 << bits).wrapping_sub(1);
        }
    }
    // A well-formed string leaves at most 4 unused bits (one base64 digit).
    if bits >= 6 {
        return Err("base64 の長さが不正です".to_owned());
    }
    // Padding is only meaningful when a partial byte is left over.
    if padding && bits == 0 {
        return Err("base64 のパディング位置が不正です".to_owned());
    }
    Ok(out)
}

fn katex_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_KATEX_RASTER);
    limits.max_image_height = Some(MAX_KATEX_RASTER);
    limits.max_alloc = Some(u64::from(MAX_KATEX_PIXELS) * 4 + 1024 * 1024);
    limits
}

/// Validate the KaTeX raster size budget (per side and total pixels).
pub fn check_katex_raster(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("KaTeX のラスタサイズが不正です".to_owned());
    }
    if width > MAX_KATEX_RASTER || height > MAX_KATEX_RASTER {
        return Err("KaTeX のラスタが大きすぎます".to_owned());
    }
    if u64::from(width) * u64::from(height) > u64::from(MAX_KATEX_PIXELS) {
        return Err("KaTeX のラスタが大きすぎます".to_owned());
    }
    Ok(())
}

/// PNG magic bytes (`\x89PNG\r\n\x1a\n`).
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Decode one KaTeX PNG (base64 from the WebView IPC) into straight RGBA.
///
/// The dimensions are validated from the PNG header *before* the pixel buffer
/// is allocated, so a runaway formula cannot blow the memory budget. The format
/// is pinned to PNG so a crafted payload cannot smuggle another decoder in.
pub fn decode_katex_png(base64: &str) -> Result<Arc<DecodedImage>, String> {
    if base64.len() > MAX_KATEX_BASE64 {
        return Err("KaTeX PNG が大きすぎます".to_owned());
    }
    let bytes = decode_base64(base64)?;
    if bytes.len() < PNG_SIGNATURE.len() || &bytes[..PNG_SIGNATURE.len()] != PNG_SIGNATURE {
        return Err("KaTeX のペイロードが PNG ではありません".to_owned());
    }
    let mut probe =
        image::ImageReader::with_format(std::io::Cursor::new(&bytes), image::ImageFormat::Png);
    probe.limits(katex_limits());
    let decoder = probe.into_decoder().map_err(|error| error.to_string())?;
    let (width, height) = decoder.dimensions();
    drop(decoder);
    check_katex_raster(width, height)?;

    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(&bytes), image::ImageFormat::Png);
    reader.limits(katex_limits());
    let decoded = reader
        .decode()
        .map_err(|error| format!("KaTeX PNG のデコードに失敗しました: {error}"))?
        .into_rgba8();
    if decoded.width() != width || decoded.height() != height {
        return Err("KaTeX PNG のサイズが一致しません".to_owned());
    }
    DecodedImage::new(width, height, decoded.into_raw())
        .map(Arc::new)
        .ok_or_else(|| "KaTeX PNG の RGBA 変換に失敗しました".to_owned())
}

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

/// Parse and lay out one formula and compute its reserved raster size without
/// rasterizing it. Used by the layout to check the KaTeX LRU *before* paying
/// for the Pure Rust raster (avoids double-occupying the 10 MB cache).
fn prepare_math(
    fonts: &mut Fonts,
    tex: &str,
    display: bool,
    base_px: f32,
) -> Result<(MathBox, u32, u32), String> {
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
    let Some(pixels) = u64::from(raster_width).checked_mul(u64::from(raster_height)) else {
        return Err("数式が大きすぎます".to_owned());
    };
    if pixels > MAX_MATH_PIXELS {
        return Err("数式が大きすぎます".to_owned());
    }
    Ok((boxed, raster_width, raster_height))
}

/// Description of an inline formula returned by [`measure_math`]. All values are
/// logical pixels: `width/height/depth` exclude the raster padding, and
/// `raster_width/raster_height` are the reserved box.
#[derive(Debug, Clone, Copy)]
pub struct MathMeasure {
    pub width: f32,
    pub height: f32,
    pub depth: f32,
    pub raster_width: u32,
    pub raster_height: u32,
}

/// The reserved raster size of a formula in logical pixels (no rasterization).
/// `Err` means the Pure Rust engine cannot render it at this size.
pub fn measure_math(
    fonts: &mut Fonts,
    tex: &str,
    display: bool,
    base_px: f32,
) -> Result<MathMeasure, String> {
    let (boxed, raster_width, raster_height) = prepare_math(fonts, tex, display, base_px)?;
    Ok(MathMeasure {
        width: boxed.width,
        height: boxed.height,
        depth: boxed.depth,
        raster_width,
        raster_height,
    })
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
    let (boxed, raster_width, raster_height) = prepare_math(fonts, tex, display, base_px)?;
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
                draw::fill_rect_rgba(pixmap, ox + x, oy + y, *w, *h, color, clip);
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
            draw::draw_cached_glyph_rgba(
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
    if !(x1.is_finite()
        && y1.is_finite()
        && x2.is_finite()
        && y2.is_finite()
        && thickness.is_finite())
    {
        return;
    }
    let dx = x2 - x1;
    let dy = y2 - y1;
    // Bound the stamping loop: a hostile / degenerate segment must never
    // block the render thread.
    let steps = (dx.abs().max(dy.abs()).ceil() as i64).clamp(1, 16_384) as i32;
    let half = thickness * 0.5;
    for step in 0..=steps {
        let t = step as f32 / steps as f32;
        let x = x1 + dx * t - half;
        let y = y1 + dy * t - half;
        draw::fill_rect_rgba(pixmap, x, y, thickness, thickness, color, clip);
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
        assert!(
            render_math(
                &mut fonts,
                None,
                r"\frac{1}{",
                true,
                theme.dark,
                theme.base_font_size,
                theme.text,
            )
            .is_err()
        );
        // Unknown commands are shown safely.
        assert!(
            render_math(
                &mut fonts,
                None,
                r"\unknowncmd{x}",
                false,
                theme.dark,
                theme.base_font_size,
                theme.text,
            )
            .is_ok()
        );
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

    /// Minimal standard base64 encoder for tests.
    fn encode_base64(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b0 = u32::from(chunk[0]);
            let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
            let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
            let triple = (b0 << 16) | (b1 << 8) | b2;
            out.push(ALPHABET[(triple >> 18) as usize & 0x3f] as char);
            out.push(ALPHABET[(triple >> 12) as usize & 0x3f] as char);
            out.push(if chunk.len() > 1 {
                ALPHABET[(triple >> 6) as usize & 0x3f] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                ALPHABET[triple as usize & 0x3f] as char
            } else {
                '='
            });
        }
        out
    }

    fn png_base64(width: u32, height: u32) -> String {
        let buffer = image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("encode png");
        encode_base64(&png.into_inner())
    }

    #[test]
    fn base64_round_trips_and_rejects_garbage() {
        for payload in [
            &b""[..],
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            &[0u8, 255, 17, 200, 3],
        ] {
            let encoded = encode_base64(payload);
            assert_eq!(decode_base64(&encoded).expect("decode"), payload);
        }
        // The canonical RFC 4648 vectors.
        assert_eq!(decode_base64("Zm9vYmFy").expect("decode"), b"foobar");
        assert_eq!(decode_base64("Zm9vYg==").expect("decode"), b"foob");
        // Whitespace (WebView line breaks) is ignored.
        assert_eq!(decode_base64("Zm9v\n YmFy").expect("decode"), b"foobar");
        assert!(decode_base64("Zm9v$mFy").is_err());
        assert!(decode_base64("Z").is_err());
        assert!(decode_base64("Zm9vYmFy=").is_err());
    }

    #[test]
    fn katex_png_ipc_payload_is_decoded_into_rgba() {
        let base64 = png_base64(7, 3);
        let image = decode_katex_png(&base64).expect("decode katex png");
        assert_eq!((image.width(), image.height()), (7, 3));
        assert_eq!(image.pixels().len(), 7 * 3 * 4);
        assert_eq!(&image.pixels()[..4], &[10, 20, 30, 255]);
        assert!(decode_katex_png("").is_err());
        assert!(decode_katex_png("not base64!").is_err());
    }

    #[test]
    fn oversized_katex_rasters_are_rejected() {
        assert!(check_katex_raster(0, 10).is_err());
        assert!(check_katex_raster(10, 0).is_err());
        assert!(check_katex_raster(MAX_KATEX_RASTER + 1, 1).is_err());
        assert!(check_katex_raster(1, MAX_KATEX_RASTER + 1).is_err());
        // 2 MP is accepted, one pixel more is not.
        assert!(check_katex_raster(2000, 1000).is_ok());
        assert!(check_katex_raster(2000, 1001).is_err());
        // A PNG whose header alone exceeds the per-side limit never decodes.
        let huge = png_base64(MAX_KATEX_RASTER + 1, 1);
        assert!(decode_katex_png(&huge).is_err());
    }

    #[test]
    fn web_math_keys_are_distinct_from_the_pure_rust_key() {
        let tex = r"\frac{a}{b}";
        let web = web_math_key(tex, true, 16.0, 40, 20, false);
        let rust = MathKey {
            source_hash: content_hash(&[tex.as_bytes(), &[u8::from(true)]]),
            width: 40,
            height: 20,
            dark: false,
        };
        assert_ne!(web, rust);
        assert_ne!(web, web_math_key(tex, false, 16.0, 40, 20, false));
        assert_ne!(web, web_math_key(tex, true, 16.0, 40, 20, true));
        assert_ne!(web, web_math_key(tex, true, 17.0, 40, 20, false));
        // 0.1 px quantization: sub-tenth differences collide on purpose.
        assert_eq!(
            web_math_key(tex, true, 16.04, 40, 20, false),
            web_math_key(tex, true, 16.0, 40, 20, false)
        );
        assert_eq!(web, web_math_key(tex, true, 16.0, 40, 20, false));
    }
}
