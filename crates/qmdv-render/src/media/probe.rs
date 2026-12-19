//! Image format detection, container header probing, and size bounds checks.

use std::path::Path;

use image::ImageDecoder as _;

use super::{
    MAX_DECODE_ALLOC_BYTES, MAX_IMAGE_DIMENSION, MAX_SOURCE_PIXELS, MAX_SVG_BYTES,
    MAX_WEBVIEW_IMAGE_BYTES, ProbeFailure,
};

pub(super) fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

/// Extension-based WebView fallback formats (not decodable by Pure Rust).
pub(super) fn is_webview_extension(extension: &str) -> bool {
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "avif" | "heic" | "heif" | "cur"
    )
}

/// Whether a local path has a WebView-fallback image extension.
pub fn is_webview_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(is_webview_extension)
}

pub(super) fn is_webview_image_url(url: &str) -> bool {
    let without_query = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .trim_end_matches('/');
    without_query
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(_, extension)| is_webview_extension(extension))
}

pub(super) fn iso_bmff_webview_brands() -> &'static [&'static str] {
    &[
        "avif", "avis", "heic", "heix", "hevc", "hevx", "heim", "heis", "hevm", "hevs", "heif",
        "mif1", "msf1",
    ]
}

/// Whether `data` starts with ISO BMFF `ftyp` whose major/compatible brands
/// identify an AVIF/HEIF-family still image.
pub fn is_iso_bmff_image_bytes(data: &[u8]) -> bool {
    if data.len() < 12 || &data[4..8] != b"ftyp" {
        return false;
    }
    let box_size = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let end = if box_size == 0 {
        data.len()
    } else {
        box_size.min(data.len()).max(16)
    };
    if end > data.len() {
        return false;
    }
    let brands = iso_bmff_webview_brands();
    // Major brand at bytes 8..12, then minor version 12..16, then compatible
    // brands in 4-byte chunks up to the ftyp box end.
    let mut cursor = 8;
    while cursor + 4 <= end.min(data.len()) {
        if cursor == 12 {
            // Skip the 4-byte minor version field.
            cursor += 4;
            continue;
        }
        if let Ok(brand) = std::str::from_utf8(&data[cursor..cursor + 4]) {
            if brands.contains(&brand) {
                return true;
            }
        }
        cursor += 4;
    }
    false
}

pub(super) fn is_cur_bytes(data: &[u8]) -> bool {
    data.len() >= 6 && data[0..4] == [0, 0, 2, 0]
}

/// Whether `data` is a recognized image format that requires the shared
/// WebView fallback (ISO BMFF AVIF/HEIC/HEIF or Windows CUR).
pub fn is_webview_image_bytes(data: &[u8]) -> bool {
    is_cur_bytes(data) || is_iso_bmff_image_bytes(data)
}

pub(super) fn cur_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if !is_cur_bytes(data) {
        return None;
    }
    let count = u16::from_le_bytes([data[4], data[5]]) as usize;
    if count == 0 {
        return None;
    }
    let mut best: Option<(u32, u32)> = None;
    for index in 0..count {
        let base = 6usize.checked_add(index.checked_mul(16)?)?;
        if base + 16 > data.len() {
            break;
        }
        let width = if data[base] == 0 {
            256
        } else {
            u32::from(data[base])
        };
        let height = if data[base + 1] == 0 {
            256
        } else {
            u32::from(data[base + 1])
        };
        let pixels = u64::from(width) * u64::from(height);
        if best.is_none_or(|(best_w, best_h)| pixels > u64::from(best_w) * u64::from(best_h)) {
            best = Some((width, height));
        }
    }
    best
}

pub(super) fn walk_isobmff_boxes(
    data: &[u8],
    mut offset: usize,
    end: usize,
    depth: u8,
    best: &mut Option<(u32, u32)>,
) {
    if depth > 8 {
        return;
    }
    while offset + 8 <= end {
        let size32 = u32::from_be_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]);
        let kind = &data[offset + 4..offset + 8];
        let (box_size, header) = if size32 == 1 {
            if offset + 16 > end {
                return;
            }
            let size64 = u64::from_be_bytes([
                data[offset + 8],
                data[offset + 9],
                data[offset + 10],
                data[offset + 11],
                data[offset + 12],
                data[offset + 13],
                data[offset + 14],
                data[offset + 15],
            ]);
            let Ok(size) = usize::try_from(size64) else {
                return;
            };
            (size, 16)
        } else if size32 == 0 {
            (end - offset, 8)
        } else {
            (size32 as usize, 8)
        };
        if box_size < header {
            return;
        }
        let Some(box_end) = offset.checked_add(box_size) else {
            return;
        };
        if box_end > end {
            return;
        }
        let payload = offset + header;
        if kind == b"ispe" && payload + 12 <= box_end {
            let width = u32::from_be_bytes([
                data[payload + 4],
                data[payload + 5],
                data[payload + 6],
                data[payload + 7],
            ]);
            let height = u32::from_be_bytes([
                data[payload + 8],
                data[payload + 9],
                data[payload + 10],
                data[payload + 11],
            ]);
            if width > 0
                && height > 0
                && width <= MAX_IMAGE_DIMENSION
                && height <= MAX_IMAGE_DIMENSION
            {
                let pixels = u64::from(width) * u64::from(height);
                if best
                    .is_none_or(|(best_w, best_h)| pixels > u64::from(best_w) * u64::from(best_h))
                {
                    *best = Some((width, height));
                }
            }
        } else if matches!(
            kind,
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"iprp" | b"ipco" | b"dinf" | b"edts"
        ) {
            walk_isobmff_boxes(data, payload, box_end, depth.saturating_add(1), best);
        } else if kind == b"meta" && payload + 4 <= box_end {
            // `meta` is a FullBox: its children follow the 4-byte version/flags.
            walk_isobmff_boxes(data, payload + 4, box_end, depth.saturating_add(1), best);
        }
        offset = box_end;
    }
}

pub(super) fn scan_ispe_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    let mut best: Option<(u32, u32)> = None;
    let mut index = 4usize;
    while index + 16 <= data.len() {
        if &data[index..index + 4] == b"ispe" {
            let box_size = u32::from_be_bytes([
                data[index - 4],
                data[index - 3],
                data[index - 2],
                data[index - 1],
            ]) as usize;
            if box_size >= 20 {
                let width = u32::from_be_bytes([
                    data[index + 8],
                    data[index + 9],
                    data[index + 10],
                    data[index + 11],
                ]);
                let height = u32::from_be_bytes([
                    data[index + 12],
                    data[index + 13],
                    data[index + 14],
                    data[index + 15],
                ]);
                if width > 0
                    && height > 0
                    && width <= MAX_IMAGE_DIMENSION
                    && height <= MAX_IMAGE_DIMENSION
                {
                    let pixels = u64::from(width) * u64::from(height);
                    if best.is_none_or(|(best_w, best_h)| {
                        pixels > u64::from(best_w) * u64::from(best_h)
                    }) {
                        best = Some((width, height));
                    }
                }
            }
        }
        index += 1;
    }
    best
}

/// Standard base64 encoding (padded) for tiny local data URLs.
pub(super) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map(u32::from);
        let b2 = chunk.get(2).copied().map(u32::from);
        let triple = (b0 << 16) | (b1.unwrap_or(0) << 8) | b2.unwrap_or(0);
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if b1.is_some() {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if b2.is_some() {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// MIME type for a WebView fallback image payload.
pub fn webview_image_mime(data: &[u8]) -> &'static str {
    if is_cur_bytes(data) || data.starts_with(&[0, 0, 1, 0]) {
        return "image/x-icon";
    }
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return "image/gif";
    }
    if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        return "image/webp";
    }
    if data.starts_with(b"BM") {
        return "image/bmp";
    }
    if data.starts_with(b"II*\0") || data.starts_with(b"MM\0*") {
        return "image/tiff";
    }
    if looks_like_svg(data)
        && strip_bom(data)
            .windows(4)
            .any(|window| window.eq_ignore_ascii_case(b"<svg"))
    {
        return "image/svg+xml";
    }
    if data.len() >= 12 && &data[4..8] == b"ftyp" {
        let brand = &data[8..12];
        if is_iso_bmff_image_bytes(data) {
            if brand == b"avif" || brand == b"avis" {
                return "image/avif";
            }
            let end = data.len().min(64);
            if end > 16 {
                for chunk in data[16..end].chunks_exact(4) {
                    if chunk == b"avif" || chunk == b"avis" {
                        return "image/avif";
                    }
                }
            }
            return "image/heic";
        }
    }
    "application/octet-stream"
}

/// Build a `data:` URL for a WebView-fallback image, rejecting payloads above
/// [`MAX_WEBVIEW_IMAGE_BYTES`] before allocating the base64 string and
/// rejecting payloads that are not recognizable images.
pub fn image_data_url(data: &[u8]) -> Result<String, String> {
    if data.len() > MAX_WEBVIEW_IMAGE_BYTES {
        return Err("画像が大きすぎます".to_owned());
    }
    let mime = webview_image_mime(data);
    if !mime.starts_with("image/") {
        return Err("画像データではありません".to_owned());
    }
    let mut url = String::with_capacity(24 + mime.len() + data.len().div_ceil(3) * 4);
    url.push_str("data:");
    url.push_str(mime);
    url.push_str(";base64,");
    url.push_str(&base64_encode(data));
    Ok(url)
}

/// Parse the natural dimensions of a WebView-fallback image from its headers
/// (AVIF/HEIC/HEIF `ispe` property or CUR directory entry).
pub fn webview_image_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if is_cur_bytes(data) {
        return cur_dimensions(data);
    }
    if !is_iso_bmff_image_bytes(data) {
        return None;
    }
    let mut best = None;
    walk_isobmff_boxes(data, 0, data.len(), 0, &mut best);
    best.or_else(|| scan_ispe_dimensions(data))
}

pub(super) fn file_header_is_webview(path: &Path) -> Option<bool> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 64];
    let read = file.read(&mut header).ok()?;
    Some(is_webview_image_bytes(&header[..read]))
}

pub(super) fn webview_dimensions_to_probe(data: &[u8]) -> Result<(u32, u32), ProbeFailure> {
    let (width, height) = webview_image_dimensions(data)
        .ok_or_else(|| ProbeFailure::Invalid("画像のサイズを取得できません".to_owned()))?;
    if width == 0 || height == 0 || width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err(ProbeFailure::Invalid("画像が大きすぎます".to_owned()));
    }
    if u64::from(width) * u64::from(height) > MAX_SOURCE_PIXELS {
        return Err(ProbeFailure::Invalid("画像が大きすぎます".to_owned()));
    }
    Ok((width, height))
}

pub(super) fn probe_file_dimensions(path: &Path, size: u64) -> Result<(u32, u32), ProbeFailure> {
    if is_svg_path(path) {
        if size > MAX_SVG_BYTES {
            return Err(ProbeFailure::Invalid("SVG が大きすぎます".to_owned()));
        }
        let data = std::fs::read(path).map_err(|error| ProbeFailure::Io(error.to_string()))?;
        return svg_dimensions(&data)
            .ok_or_else(|| ProbeFailure::Invalid("SVG のサイズを取得できません".to_owned()));
    }
    let webview_extension = is_webview_image_path(path);
    let webview_header = if webview_extension {
        true
    } else {
        file_header_is_webview(path).unwrap_or(false)
    };
    if webview_extension || webview_header {
        if size as usize > MAX_WEBVIEW_IMAGE_BYTES {
            return Err(ProbeFailure::Invalid("画像が大きすぎます".to_owned()));
        }
        let data = std::fs::read(path).map_err(|error| ProbeFailure::Io(error.to_string()))?;
        // A mislabelled extension (e.g. a PNG named .avif) still falls back to
        // the regular image decoders when it has no WebView-fallback magic.
        if is_webview_image_bytes(&data) {
            return webview_dimensions_to_probe(&data);
        }
        // Mislabelled extensions (e.g. a PNG named .avif) fall through to the
        // regular image decoders below.
    }
    let mut reader = image::ImageReader::open(path)
        .map_err(|error| ProbeFailure::Io(error.to_string()))?
        .with_guessed_format()
        .map_err(|error| ProbeFailure::Io(error.to_string()))?;
    reader.limits(dimension_limits());
    reader.into_dimensions().map_err(|error| match error {
        image::ImageError::IoError(_) => ProbeFailure::Io(error.to_string()),
        _ => ProbeFailure::Invalid(error.to_string()),
    })
}

/// Resource limits applied to every decoder.
pub(super) fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    limits
}

/// Header-only limits (no allocation budget needed).
pub(super) fn dimension_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = None;
    limits
}

/// Approximate bytes one pixel occupies in the decoder's output buffer.
pub(super) fn bytes_per_pixel(color: image::ColorType) -> u64 {
    use image::ColorType;
    match color {
        ColorType::L8 => 1,
        ColorType::La8 => 2,
        ColorType::Rgb8 => 3,
        ColorType::Rgba8 => 4,
        ColorType::L16 => 2,
        ColorType::La16 => 4,
        ColorType::Rgb16 => 6,
        ColorType::Rgba16 => 8,
        ColorType::Rgb32F => 12,
        ColorType::Rgba32F => 16,
        _ => 4,
    }
}

/// Peak bytes a decode of `width × height` at `color` needs.
///
/// 8-bit RGB/RGBA decodes are resized before conversion, so only one full-size
/// buffer is needed. Other formats are converted to RGBA first.
pub fn decode_peak_bytes(width: u32, height: u32, color: image::ColorType) -> u64 {
    let pixels = u64::from(width) * u64::from(height);
    let source = pixels * bytes_per_pixel(color);
    let conversion = match color {
        image::ColorType::Rgb8 | image::ColorType::Rgba8 => 0,
        _ => pixels * 4,
    };
    source + conversion
}

/// Reject images whose header alone promises an unsafe decode.
pub(super) fn check_source_size(
    width: u32,
    height: u32,
    color: image::ColorType,
) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("画像サイズが不正です".to_owned());
    }
    if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err("画像が大きすぎます".to_owned());
    }
    if u64::from(width) * u64::from(height) > MAX_SOURCE_PIXELS {
        return Err("画像が大きすぎます".to_owned());
    }
    if decode_peak_bytes(width, height, color) > MAX_DECODE_ALLOC_BYTES {
        return Err("画像が大きすぎます".to_owned());
    }
    Ok(())
}

/// Natural dimensions of an SVG document from its width/height/viewBox.
pub fn svg_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    let data = strip_bom(data);
    let text = String::from_utf8_lossy(data);
    let tokens = qmdv_core::html::tokenize(&text);
    let svg = tokens.iter().find(|token| {
        matches!(token.kind, qmdv_core::html::TokenKind::Open(name) if name.eq_ignore_ascii_case("svg"))
    })?;
    let width = svg.attr("width").and_then(qmdv_core::html::parse_length);
    let height = svg.attr("height").and_then(qmdv_core::html::parse_length);
    let view_box = svg
        .attr("viewBox")
        .or_else(|| svg.attr("viewbox"))
        .and_then(parse_view_box);
    match (width, height, view_box) {
        (Some(width), Some(height), _) => Some((round_size(width), round_size(height))),
        (Some(width), None, Some((_, _, view_width, view_height))) => {
            let ratio = view_height.max(1.0) / view_width.max(1.0);
            Some((round_size(width), round_size(width * ratio)))
        }
        (None, Some(height), Some((_, _, view_width, view_height))) => {
            let ratio = view_width.max(1.0) / view_height.max(1.0);
            Some((round_size(height * ratio), round_size(height)))
        }
        (None, None, Some((_, _, view_width, view_height))) => {
            Some((round_size(view_width), round_size(view_height)))
        }
        _ => Some((300, 150)),
    }
}

/// `min-x min-y width height` from a viewBox attribute.
pub(super) fn parse_view_box(value: &str) -> Option<(f32, f32, f32, f32)> {
    let numbers: Vec<f32> = value
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse::<f32>().ok())
        .collect();
    if numbers.len() != 4 {
        return None;
    }
    let width = numbers[2];
    let height = numbers[3];
    (width > 0.0 && height > 0.0 && width.is_finite() && height.is_finite())
        .then_some((numbers[0], numbers[1], width, height))
}

pub(super) fn round_size(value: f32) -> u32 {
    value.round().clamp(1.0, 100_000.0) as u32
}

/// Probe the natural pixel dimensions of in-memory image bytes (header only).
///
/// Shared by the app's remote-image worker after a bounded download and by
/// local decode paths. SVG bytes are bounded by [`MAX_SVG_BYTES`]; WebView
/// fallback formats (AVIF/HEIC/HEIF/CUR) parse their container headers.
pub fn probe_image_bytes(data: &[u8]) -> Result<(u32, u32), String> {
    if is_webview_image_bytes(data) {
        if data.len() > MAX_WEBVIEW_IMAGE_BYTES {
            return Err("画像が大きすぎます".to_owned());
        }
        let (width, height) = webview_image_dimensions(data)
            .ok_or_else(|| "画像のサイズを取得できません".to_owned())?;
        if width == 0 || height == 0 || width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION
        {
            return Err("画像が大きすぎます".to_owned());
        }
        if u64::from(width) * u64::from(height) > MAX_SOURCE_PIXELS {
            return Err("画像が大きすぎます".to_owned());
        }
        return Ok((width, height));
    }
    if looks_like_svg(data) {
        if data.len() as u64 > MAX_SVG_BYTES {
            return Err("SVG が大きすぎます".to_owned());
        }
        let (width, height) =
            svg_dimensions(data).ok_or_else(|| "SVG のサイズを取得できません".to_owned())?;
        if width == 0 || height == 0 || width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION
        {
            return Err("画像が大きすぎます".to_owned());
        }
        return Ok((width, height));
    }
    let mut probe = image_reader_for_bytes(data)?;
    probe.limits(dimension_limits());
    let decoder = probe.into_decoder().map_err(|error| error.to_string())?;
    let (width, height) = decoder.dimensions();
    let color = decoder.color_type();
    check_source_size(width, height, color)?;
    Ok((width, height))
}

pub(super) fn strip_bom(data: &[u8]) -> &[u8] {
    data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data)
}

/// Heuristic TGA header check (TGA has no magic bytes and the `image` crate's
/// byte-guessing does not recognize it).
pub(super) fn looks_like_tga(data: &[u8]) -> bool {
    if data.len() < 18 {
        return false;
    }
    let id_length = data[0] as usize;
    let color_map_type = data[1];
    let image_type = data[2];
    if !matches!(image_type, 1 | 2 | 3 | 9 | 10 | 11) || color_map_type > 1 {
        return false;
    }
    if (image_type == 1 || image_type == 9)
        && (color_map_type != 1 || data.len() < 18 + id_length + 3)
    {
        return false;
    }
    let width = u16::from_le_bytes([data[12], data[13]]);
    let height = u16::from_le_bytes([data[14], data[15]]);
    let bits = data[16];
    !(width == 0
        || height == 0
        || u32::from(width) > MAX_IMAGE_DIMENSION
        || u32::from(height) > MAX_IMAGE_DIMENSION
        || !matches!(bits, 8 | 15 | 16 | 24 | 32))
}

pub(super) fn image_reader_for_bytes(
    data: &[u8],
) -> Result<image::ImageReader<std::io::Cursor<&[u8]>>, String> {
    if looks_like_tga(data) {
        return Ok(image::ImageReader::with_format(
            std::io::Cursor::new(data),
            image::ImageFormat::Tga,
        ));
    }
    image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|error| error.to_string())
}

pub(super) fn looks_like_svg(data: &[u8]) -> bool {
    let data = strip_bom(data);
    let prefix = &data[..data.len().min(512)];
    let text = String::from_utf8_lossy(prefix);
    let trimmed = text.trim_start();
    trimmed.starts_with("<svg")
        || trimmed.starts_with("<?xml")
        || trimmed.starts_with("<!DOCTYPE svg")
        || trimmed.starts_with("<!--")
}

/// Bound the rasterization target of an SVG (defence in depth: layout scales
/// images down to the viewport, but `decode_bytes` is public).
pub(super) fn check_raster_target(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("invalid size".to_owned());
    }
    if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err("画像が大きすぎます".to_owned());
    }
    if u64::from(width) * u64::from(height) > MAX_SOURCE_PIXELS {
        return Err("画像が大きすぎます".to_owned());
    }
    Ok(())
}
