//! Pure-Rust image/SVG rasterization and bounded animation frame decoding.

use std::sync::Arc;
use std::time::UNIX_EPOCH;

use image::{AnimationDecoder as _, ImageDecoder as _};

use crate::image_cache::{AnimationFrame, DecodedImage};

use super::probe::{
    check_raster_target, check_source_size, decode_limits, dimension_limits,
    image_reader_for_bytes, is_webview_image_bytes, looks_like_svg, strip_bom,
};
use super::{
    ImageDecodeStatus, ImageRequest, ImageSource, MAX_ANIMATION_BYTES, MAX_ANIMATION_FRAMES,
    MAX_SVG_BYTES, MAX_SVG_RASTER_DIMENSION, MAX_WEBVIEW_IMAGE_BYTES, clamp_frame_delay_ms,
    transient_io_error,
};

/// Decode one image request. Intended to run on a worker thread.
pub fn decode_image(request: &ImageRequest) -> Result<Arc<DecodedImage>, String> {
    match decode_image_status(request)? {
        ImageDecodeStatus::Decoded(image) => Ok(image),
        ImageDecodeStatus::NeedsWebView => Err("WebView が必要な画像形式です".to_owned()),
    }
}

/// Worker-side decode that distinguishes WebView fallback formats.
pub fn decode_image_status(request: &ImageRequest) -> Result<ImageDecodeStatus, String> {
    let ImageSource::Local(path) = &request.source else {
        return Err("not a local image".to_owned());
    };
    let metadata = std::fs::metadata(path).map_err(|error| transient_io_error(&error))?;
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0);
    if mtime != request.key.mtime {
        return Err("変更されたため破棄".to_owned());
    }
    let data = std::fs::read(path).map_err(|error| transient_io_error(&error))?;
    if is_webview_image_bytes(&data) {
        return Ok(ImageDecodeStatus::NeedsWebView);
    }
    decode_bytes_status(&data, request.key.width, request.key.height)
}

/// Decode in-memory image bytes, reporting when the format needs the shared
/// WebView fallback instead of a plain error.
pub fn decode_image_bytes_status(
    data: &[u8],
    width: u32,
    height: u32,
) -> Result<ImageDecodeStatus, String> {
    if is_webview_image_bytes(data) {
        if data.len() > MAX_WEBVIEW_IMAGE_BYTES {
            return Err("画像が大きすぎます".to_owned());
        }
        if width == 0 || height == 0 {
            return Err("invalid size".to_owned());
        }
        return Ok(ImageDecodeStatus::NeedsWebView);
    }
    decode_image_bytes(data, width, height).map(ImageDecodeStatus::Decoded)
}

/// Like [`decode_bytes`], returning [`ImageDecodeStatus::NeedsWebView`] for
/// formats that must be rasterized by the OS WebView.
pub fn decode_bytes_status(
    data: &[u8],
    width: u32,
    height: u32,
) -> Result<ImageDecodeStatus, String> {
    if is_webview_image_bytes(data) {
        if width == 0 || height == 0 {
            return Err("invalid size".to_owned());
        }
        return Ok(ImageDecodeStatus::NeedsWebView);
    }
    decode_bytes(data, width, height).map(ImageDecodeStatus::Decoded)
}

/// Decode in-memory image bytes to an exact display size (RGBA, straight
/// alpha). Remote SVGs are parsed with [`svg_options_no_images`], so a hostile
/// remote SVG can never read local files or fetch external resources through
/// `<image href>`.
pub fn decode_image_bytes(
    data: &[u8],
    width: u32,
    height: u32,
) -> Result<Arc<DecodedImage>, String> {
    if width == 0 || height == 0 {
        return Err("invalid size".to_owned());
    }
    if looks_like_svg(data) {
        if data.len() as u64 > MAX_SVG_BYTES {
            return Err("SVG が大きすぎます".to_owned());
        }
        return decode_svg_with(data, width, height, svg_options_no_images());
    }
    decode_raster_bytes(data, width, height)
}

/// Decode bytes to an exact display size (RGBA, straight alpha).
pub fn decode_bytes(data: &[u8], width: u32, height: u32) -> Result<Arc<DecodedImage>, String> {
    if width == 0 || height == 0 {
        return Err("invalid size".to_owned());
    }
    if looks_like_svg(data) {
        return decode_svg(data, width, height);
    }
    decode_raster_bytes(data, width, height)
}

pub(super) fn decode_raster_bytes(
    data: &[u8],
    width: u32,
    height: u32,
) -> Result<Arc<DecodedImage>, String> {
    // Header probe first: dimensions and the decoder's native color type are
    // known before any pixel buffer is allocated.
    let mut probe = image_reader_for_bytes(data)?;
    probe.limits(dimension_limits());
    let decoder = probe.into_decoder().map_err(|error| error.to_string())?;
    let (source_width, source_height) = decoder.dimensions();
    let color = decoder.color_type();
    check_source_size(source_width, source_height, color)?;
    drop(decoder);

    if let Some(animated) = try_decode_animated_bytes(data, width, height)? {
        return Ok(animated);
    }

    let mut reader = image_reader_for_bytes(data)?;
    reader.limits(decode_limits());
    let decoded = reader.decode().map_err(|error| error.to_string())?;
    let pixels = resize_to_rgba(decoded, width, height)?;
    DecodedImage::new(width, height, pixels)
        .map(Arc::new)
        .ok_or_else(|| "デコード結果のサイズが不正です".to_owned())
}

/// Shrink `(width, height)` proportionally so at least 2 RGBA frames fit
/// within `MAX_ANIMATION_BYTES`.
pub(super) fn animation_target_size(width: u32, height: u32) -> (u32, u32) {
    let mut w = width.max(1);
    let mut h = height.max(1);
    let max_frame_bytes = (MAX_ANIMATION_BYTES / 2).max(4) as u64;
    let frame_bytes = u64::from(w).saturating_mul(u64::from(h)).saturating_mul(4);
    if frame_bytes > max_frame_bytes {
        let scale = (max_frame_bytes as f64 / frame_bytes as f64).sqrt();
        w = ((f64::from(w) * scale).floor() as u32).max(1);
        h = ((f64::from(h) * scale).floor() as u32).max(1);
        while u64::from(w) * u64::from(h) * 4 > max_frame_bytes {
            if w >= h && w > 1 {
                w -= 1;
            } else if h > 1 {
                h -= 1;
            } else {
                break;
            }
        }
    }
    (w, h)
}

/// Collect animation frames while enforcing `MAX_ANIMATION_FRAMES` and
/// `MAX_ANIMATION_BYTES`. When the frame cap is reached, every odd frame is
/// folded into the preceding frame (summing delays) and the sampling stride
/// doubles so the whole animation timeline stays represented.
pub(super) fn collect_animation_frames<'a>(
    raw_frames: image::Frames<'a>,
    target_w: u32,
    target_h: u32,
) -> Result<Option<Arc<DecodedImage>>, String> {
    let frame_bytes = (target_w as usize)
        .checked_mul(target_h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "アニメーションサイズが不正です".to_owned())?;
    let max_frames = (MAX_ANIMATION_BYTES / frame_bytes.max(1)).clamp(2, MAX_ANIMATION_FRAMES);

    let mut frames: Vec<AnimationFrame> = Vec::new();
    let mut stride: usize = 1;
    let mut pending_delay: u64 = 0;
    // Cap total decoded source frames so pathological GIF/APNG files cannot
    // stall the decode worker indefinitely.
    const MAX_RAW_FRAMES: usize = MAX_ANIMATION_FRAMES * 4;

    for (seen, frame_result) in raw_frames.enumerate() {
        let frame = frame_result.map_err(|error| error.to_string())?;
        let (numer, denom) = frame.delay().numer_denom_ms();
        let raw_ms = if denom == 0 {
            u64::from(numer)
        } else {
            (u64::from(numer) + u64::from(denom) / 2) / u64::from(denom)
        };
        let delay = u64::from(clamp_frame_delay_ms(raw_ms));
        if seen >= MAX_RAW_FRAMES {
            break;
        }
        let take = seen % stride == 0;
        if !take {
            pending_delay = pending_delay.saturating_add(delay);
            continue;
        }
        if frames.len() >= max_frames {
            // Merge every odd frame into the previous frame to halve count.
            let mut merged = Vec::with_capacity(frames.len().div_ceil(2));
            let mut iter = frames.into_iter();
            while let Some(mut kept) = iter.next() {
                if let Some(dropped) = iter.next() {
                    kept.delay_ms = kept.delay_ms.saturating_add(dropped.delay_ms).min(10_000);
                }
                merged.push(kept);
            }
            frames = merged;
            stride = stride.saturating_mul(2);
        }
        if pending_delay > 0 {
            if let Some(last) = frames.last_mut() {
                last.delay_ms =
                    (u64::from(last.delay_ms).saturating_add(pending_delay)).min(10_000) as u32;
            }
            pending_delay = 0;
        }
        let rgba = frame.into_buffer();
        let fitted = fit_image(rgba, target_w, target_h);
        frames.push(AnimationFrame {
            pixels: fitted.into_raw(),
            delay_ms: delay as u32,
        });
    }
    if pending_delay > 0 {
        if let Some(last) = frames.last_mut() {
            last.delay_ms =
                (u64::from(last.delay_ms).saturating_add(pending_delay)).min(10_000) as u32;
        }
    }
    if frames.len() < 2 {
        return Ok(None);
    }
    DecodedImage::new_animated(target_w, target_h, frames)
        .map(|img| Some(Arc::new(img)))
        .ok_or_else(|| "デコード結果のサイズが不正です".to_owned())
}

/// Attempt to decode multi-frame GIF / WebP / APNG bytes. Returns `Ok(None)`
/// for static images so callers proceed with the regular single-frame path.
pub(super) fn try_decode_animated_bytes(
    data: &[u8],
    width: u32,
    height: u32,
) -> Result<Option<Arc<DecodedImage>>, String> {
    let (target_w, target_h) = animation_target_size(width, height);
    // GIF (GIF87a / GIF89a)
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        let mut decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(data))
            .map_err(|error| error.to_string())?;
        let _ = decoder.set_limits(decode_limits());
        return collect_animation_frames(decoder.into_frames(), target_w, target_h);
    }
    // WebP (RIFF....WEBP)
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        let mut decoder = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(data))
            .map_err(|error| error.to_string())?;
        if !decoder.has_animation() {
            return Ok(None);
        }
        let _ = decoder.set_limits(decode_limits());
        return collect_animation_frames(decoder.into_frames(), target_w, target_h);
    }
    // PNG / APNG
    if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        let mut decoder = image::codecs::png::PngDecoder::new(std::io::Cursor::new(data))
            .map_err(|error| error.to_string())?;
        if !decoder.is_apng().unwrap_or(false) {
            return Ok(None);
        }
        let _ = decoder.set_limits(decode_limits());
        let apng = decoder.apng().map_err(|error| error.to_string())?;
        return collect_animation_frames(apng.into_frames(), target_w, target_h);
    }
    Ok(None)
}

/// Resize a decoded image to `width × height` and return straight RGBA bytes.
///
/// 8-bit RGB/RGBA images are resized *before* the RGBA conversion so a large
/// source only ever holds one full-size buffer.
pub(super) fn resize_to_rgba(
    decoded: image::DynamicImage,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, String> {
    use image::DynamicImage;
    match decoded {
        DynamicImage::ImageRgba8(image) => {
            let fitted = fit_image(image, width, height);
            Ok(fitted.into_raw())
        }
        DynamicImage::ImageRgb8(image) => {
            let fitted = fit_image(image, width, height);
            Ok(DynamicImage::ImageRgb8(fitted).into_rgba8().into_raw())
        }
        other => {
            // Low bit-depth / floating point formats are rare; convert first
            // (the header check already bounded the peak).
            let rgba = other.into_rgba8();
            Ok(fit_image(rgba, width, height).into_raw())
        }
    }
}

pub(super) fn fit_image<P>(
    image: image::ImageBuffer<P, Vec<u8>>,
    width: u32,
    height: u32,
) -> image::ImageBuffer<P, Vec<u8>>
where
    P: image::Pixel<Subpixel = u8> + 'static,
{
    if image.width() == width && image.height() == height {
        image
    } else {
        image::imageops::resize(&image, width, height, image::imageops::FilterType::Triangle)
    }
}

/// svg options that never touch the filesystem or the network.
pub(super) fn svg_options() -> usvg::Options<'static> {
    svg_options_inner(true)
}

/// svg options for untrusted engine output (mermaid.js): neither string nor
/// `data:` image references are resolved, so `<image href="data:…">` cannot be
/// used as an image bomb.
pub(super) fn svg_options_no_images() -> usvg::Options<'static> {
    svg_options_inner(false)
}

pub(super) fn svg_options_inner(allow_data: bool) -> usvg::Options<'static> {
    usvg::Options {
        // The default string resolver opens relative/absolute paths, including
        // `file:///…` and UNC paths. A document must not be able to read
        // arbitrary local files through `<image href>`, so external references
        // are dropped.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: if allow_data {
                usvg::ImageHrefResolver::default_data_resolver()
            } else {
                Box::new(
                    |_mime: &str, _data: std::sync::Arc<Vec<u8>>, _options: &usvg::Options| None,
                )
            },
            resolve_string: Box::new(|_href, _options| None),
        },
        // `usvg::Options::default()` ships an *empty* font database, which
        // silently drops every `<text>` element. Share one lazily loaded system
        // database (mermaid.js SVGs are text-heavy) across all SVG renders.
        font_family: "sans-serif".to_owned(),
        fontdb: svg_fontdb(),
        ..usvg::Options::default()
    }
}

/// Lazily loaded, process-wide font database for SVG text.
pub(super) fn svg_fontdb() -> std::sync::Arc<fontdb::Database> {
    static DB: std::sync::OnceLock<std::sync::Arc<fontdb::Database>> = std::sync::OnceLock::new();
    DB.get_or_init(|| {
        // Reuse the viewer's Japanese-first database (Chinese-only faces are
        // dropped, generic families point at JP fonts) so SVG `<text>` that
        // plays fallback picks Japanese glyph shapes too.
        std::sync::Arc::new(crate::fonts::system_font_database())
    })
    .clone()
}

pub(super) fn decode_svg(
    data: &[u8],
    width: u32,
    height: u32,
) -> Result<Arc<DecodedImage>, String> {
    decode_svg_with(data, width, height, svg_options())
}

pub(super) fn decode_svg_with(
    data: &[u8],
    width: u32,
    height: u32,
    options: usvg::Options<'static>,
) -> Result<Arc<DecodedImage>, String> {
    check_raster_target(width, height)?;
    let data = strip_bom(data);
    let tree = usvg::Tree::from_data(data, &options).map_err(|error| format!("SVG: {error}"))?;
    let size = tree.size();
    let scale_x = width as f32 / size.width().max(1.0);
    let scale_y = height as f32 / size.height().max(1.0);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| "SVG の描画領域を確保できません".to_owned())?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale_x, scale_y),
        &mut pixmap.as_mut(),
    );
    pixmap_to_decoded_image(pixmap, width, height)
}

/// Rasterize an in-memory SVG document (used for mermaid.js output) into a
/// straight-alpha RGBA image of exactly `width × height`.
///
/// The SVG is scaled uniformly to fit and centred, so a diagram is never
/// distorted when the reserved box's aspect ratio differs from the SVG's.
pub fn render_svg(svg: &str, width: u32, height: u32) -> Result<Arc<DecodedImage>, String> {
    check_raster_target(width, height)?;
    if width > MAX_SVG_RASTER_DIMENSION || height > MAX_SVG_RASTER_DIMENSION {
        return Err("SVG のラスタが大きすぎます".to_owned());
    }
    if svg.len() as u64 > MAX_SVG_BYTES {
        return Err("SVG が大きすぎます".to_owned());
    }
    let tree = usvg::Tree::from_str(svg, &svg_options_no_images())
        .map_err(|error| format!("SVG: {error}"))?;
    let size = tree.size();
    let scale = (width as f32 / size.width().max(1.0))
        .min(height as f32 / size.height().max(1.0))
        .max(0.001);
    let dx = (width as f32 - size.width() * scale) * 0.5;
    let dy = (height as f32 - size.height() * scale) * 0.5;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| "SVG の描画領域を確保できません".to_owned())?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(dx, dy),
        &mut pixmap.as_mut(),
    );
    pixmap_to_decoded_image(pixmap, width, height)
}

/// Convert a premultiplied `resvg::tiny_skia::Pixmap` to a straight-alpha
/// [`DecodedImage`] in place (buffer is moved out, never copied).
fn pixmap_to_decoded_image(
    pixmap: resvg::tiny_skia::Pixmap,
    width: u32,
    height: u32,
) -> Result<Arc<DecodedImage>, String> {
    let mut pixels = pixmap.take();
    for chunk in pixels.chunks_exact_mut(4) {
        let alpha = chunk[3] as u32;
        if alpha == 0 {
            chunk[0] = 0;
            chunk[1] = 0;
            chunk[2] = 0;
        } else {
            for channel in &mut chunk[..3] {
                *channel = (u32::from(*channel) * 255)
                    .checked_div(alpha)
                    .unwrap_or(0)
                    .min(255) as u8;
            }
        }
    }
    DecodedImage::new(width, height, pixels)
        .map(Arc::new)
        .ok_or_else(|| "SVG のデコード結果が不正です".to_owned())
}
