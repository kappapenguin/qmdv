//! Image sources, synchronous header probing and asynchronous decoding.
//!
//! Layout must know an image's *final* size before the pixels are available
//! (otherwise the placeholder would shift the document when decoding
//! finishes), so headers are probed synchronously while the actual decode is
//! handed to a worker thread. Remote URLs are never fetched; they render as a
//! placeholder.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use qmdv_core::links::{classify_link, LinkTarget};

use crate::image_cache::{DecodedImage, ImageCache, ImageKey, DEFAULT_IMAGE_CACHE_BYTES};

/// Largest bitmap we are willing to decode. 24 MP ≈ 96 MB RGBA; the decoded
/// result is immediately resized to the display size, but this guard keeps a
/// hostile/huge file from blowing the process memory budget.
const MAX_SOURCE_PIXELS: u64 = 24_000_000;

/// Where an image comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    /// A local file (resolved against the document directory).
    Local(PathBuf),
    /// An `http(s)`/other URL. Never fetched.
    Remote(String),
    /// A `data:` URI (currently unsupported).
    Data(String),
    /// Empty or unusable destination.
    Invalid,
}

/// Resolve an image URL against the document directory.
pub fn resolve_source(url: &str, base_dir: &Path) -> ImageSource {
    let url = url.trim();
    if url.is_empty() {
        return ImageSource::Invalid;
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("data:") {
        return ImageSource::Data(url.to_owned());
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return ImageSource::Remote(url.to_owned());
    }
    // Protocol-relative and UNC paths must never be probed: `fs::metadata`
    // would start an SMB request. Other schemes are not local images either.
    if url.starts_with("//") || url.starts_with("\\\\") {
        return ImageSource::Invalid;
    }
    match classify_link(url, base_dir) {
        LinkTarget::File(path) => ImageSource::Local(path),
        LinkTarget::External(url) => ImageSource::Remote(url),
        LinkTarget::Anchor(_) | LinkTarget::None => ImageSource::Invalid,
    }
}

/// One image decode job for the app's worker thread.
#[derive(Debug, Clone)]
pub struct ImageRequest {
    pub key: ImageKey,
    pub source: ImageSource,
}

/// Per-tab context for resolving and looking up images.
#[derive(Clone, Debug)]
pub struct MediaContext {
    pub base_dir: PathBuf,
    pub images: SharedImages,
}

impl MediaContext {
    pub fn new(base_dir: PathBuf, images: SharedImages) -> Self {
        Self { base_dir, images }
    }
}

struct Inner {
    cache: Mutex<ImageCache>,
    dimensions: Mutex<HashMap<(PathBuf, u64), (u32, u32)>>,
    pending: Mutex<HashSet<ImageKey>>,
    failed: Mutex<HashMap<ImageKey, String>>,
}

/// Process-wide image cache + decode bookkeeping, shared by every window.
#[derive(Clone)]
pub struct SharedImages {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for SharedImages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedImages").finish_non_exhaustive()
    }
}

impl Default for SharedImages {
    fn default() -> Self {
        Self::new(DEFAULT_IMAGE_CACHE_BYTES)
    }
}

impl SharedImages {
    pub fn new(limit: usize) -> Self {
        Self {
            inner: Arc::new(Inner {
                cache: Mutex::new(ImageCache::new(limit)),
                dimensions: Mutex::new(HashMap::new()),
                pending: Mutex::new(HashSet::new()),
                failed: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn cache_used_bytes(&self) -> usize {
        self.inner
            .cache
            .lock()
            .map(|cache| cache.used_bytes())
            .unwrap_or(0)
    }

    pub fn cached(&self, key: &ImageKey) -> Option<Arc<DecodedImage>> {
        self.inner.cache.lock().ok()?.get(key)
    }

    /// Synchronously probe an image's natural pixel size (header only).
    pub fn probe(&self, source: &ImageSource) -> Result<(u32, u32), String> {
        let (path, mtime) = match source {
            ImageSource::Local(path) => local_id(path)?,
            ImageSource::Remote(_) => return Err("remote".to_owned()),
            ImageSource::Data(_) => return Err("data-uri".to_owned()),
            ImageSource::Invalid => return Err("invalid".to_owned()),
        };
        let key = (path.clone(), mtime);
        if let Ok(dimensions) = self.inner.dimensions.lock() {
            if let Some(size) = dimensions.get(&key) {
                return Ok(*size);
            }
        }
        let size = probe_file_dimensions(&path)?;
        if let Ok(mut dimensions) = self.inner.dimensions.lock() {
            dimensions.insert(key, size);
        }
        Ok(size)
    }

    /// Build the cache key for a source at a display size, reporting why it
    /// cannot be decoded when it is not a local file.
    pub fn key_for(
        &self,
        source: &ImageSource,
        width: u32,
        height: u32,
    ) -> Result<ImageKey, String> {
        match source {
            ImageSource::Local(path) => {
                let (_, mtime) = local_id(path)?;
                Ok(ImageKey {
                    path: path.clone(),
                    mtime,
                    width,
                    height,
                })
            }
            ImageSource::Remote(_) => Err("remote".to_owned()),
            ImageSource::Data(_) => Err("data-uri".to_owned()),
            ImageSource::Invalid => Err("invalid".to_owned()),
        }
    }

    /// Mark an image as being decoded. Returns `None` when another frame (or
    /// an earlier failure) already covers the key.
    pub fn request_decode(
        &self,
        source: &ImageSource,
        width: u32,
        height: u32,
    ) -> Option<ImageRequest> {
        let key = self.key_for(source, width, height).ok()?;
        if self.cached(&key).is_some() {
            return None;
        }
        if self
            .inner
            .failed
            .lock()
            .map(|failed| failed.contains_key(&key))
            .unwrap_or(true)
        {
            return None;
        }
        let mut pending = self.inner.pending.lock().ok()?;
        if !pending.insert(key.clone()) {
            return None;
        }
        Some(ImageRequest {
            key,
            source: source.clone(),
        })
    }

    /// Record the outcome of a background decode.
    pub fn finish(&self, key: ImageKey, result: Result<Arc<DecodedImage>, String>) {
        if let Ok(mut pending) = self.inner.pending.lock() {
            pending.remove(&key);
        }
        match result {
            Ok(image) => {
                let inserted = self
                    .inner
                    .cache
                    .lock()
                    .map(|mut cache| cache.insert(key.clone(), image))
                    .unwrap_or(false);
                if !inserted {
                    if let Ok(mut failed) = self.inner.failed.lock() {
                        failed.insert(key, "画像が大きすぎます".to_owned());
                    }
                }
            }
            Err(reason) => {
                if let Ok(mut failed) = self.inner.failed.lock() {
                    failed.insert(key, reason);
                }
            }
        }
    }

    pub fn failure(&self, key: &ImageKey) -> Option<String> {
        self.inner.failed.lock().ok()?.get(key).cloned()
    }
}

fn local_id(path: &Path) -> Result<(PathBuf, u64), String> {
    let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("not a file".to_owned());
    }
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0);
    Ok((path.to_path_buf(), mtime))
}

fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

fn probe_file_dimensions(path: &Path) -> Result<(u32, u32), String> {
    if is_svg_path(path) {
        let data = std::fs::read(path).map_err(|error| error.to_string())?;
        return svg_dimensions(&data).ok_or_else(|| "SVG のサイズを取得できません".to_owned());
    }
    let reader = image::ImageReader::open(path)
        .map_err(|error| error.to_string())?
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    reader.into_dimensions().map_err(|error| error.to_string())
}

/// Natural dimensions of an SVG document from its width/height/viewBox.
pub fn svg_dimensions(data: &[u8]) -> Option<(u32, u32)> {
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
fn parse_view_box(value: &str) -> Option<(f32, f32, f32, f32)> {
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

fn round_size(value: f32) -> u32 {
    value.round().clamp(1.0, 100_000.0) as u32
}

/// Decode one image request. Intended to run on a worker thread.
pub fn decode_image(request: &ImageRequest) -> Result<Arc<DecodedImage>, String> {
    let ImageSource::Local(path) = &request.source else {
        return Err("not a local image".to_owned());
    };
    let (_, mtime) = local_id(path)?;
    if mtime != request.key.mtime {
        return Err("変更されたため破棄".to_owned());
    }
    let data = std::fs::read(path).map_err(|error| error.to_string())?;
    decode_bytes(&data, request.key.width, request.key.height)
}

/// Decode bytes to an exact display size (RGBA, straight alpha).
pub fn decode_bytes(data: &[u8], width: u32, height: u32) -> Result<Arc<DecodedImage>, String> {
    if width == 0 || height == 0 {
        return Err("invalid size".to_owned());
    }
    if looks_like_svg(data) {
        return decode_svg(data, width, height);
    }
    if let Some((source_width, source_height)) = raster_dimensions(data) {
        if u64::from(source_width) * u64::from(source_height) > MAX_SOURCE_PIXELS {
            return Err("画像が大きすぎます".to_owned());
        }
    }
    let decoded = image::load_from_memory(data).map_err(|error| error.to_string())?;
    let rgba = decoded.to_rgba8();
    let pixels = if rgba.width() == width && rgba.height() == height {
        rgba.into_raw()
    } else {
        image::imageops::resize(&rgba, width, height, image::imageops::FilterType::Triangle)
            .into_raw()
    };
    DecodedImage::new(width, height, pixels)
        .map(Arc::new)
        .ok_or_else(|| "デコード結果のサイズが不正です".to_owned())
}

fn looks_like_svg(data: &[u8]) -> bool {
    let prefix = &data[..data.len().min(512)];
    let text = String::from_utf8_lossy(prefix);
    let trimmed = text.trim_start();
    trimmed.starts_with("<svg")
        || trimmed.starts_with("<?xml")
        || trimmed.starts_with("<!DOCTYPE svg")
        || trimmed.starts_with("<!--")
}

fn raster_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

fn decode_svg(data: &[u8], width: u32, height: u32) -> Result<Arc<DecodedImage>, String> {
    let tree = usvg::Tree::from_data(data, &usvg::Options::default())
        .map_err(|error| format!("SVG: {error}"))?;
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
    // resvg/tiny-skia produce premultiplied RGBA; the renderer blits straight
    // alpha like the rest of its drawing code.
    let source = pixmap.data();
    let mut pixels = Vec::with_capacity(source.len());
    for chunk in source.chunks_exact(4) {
        let alpha = chunk[3] as u32;
        if alpha == 0 {
            pixels.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let channel = |value: u8| {
                (u32::from(value) * 255)
                    .checked_div(alpha)
                    .unwrap_or(0)
                    .min(255) as u8
            };
            pixels.push(channel(chunk[0]));
            pixels.push(channel(chunk[1]));
            pixels.push(channel(chunk[2]));
            pixels.push(alpha as u8);
        }
    }
    DecodedImage::new(width, height, pixels)
        .map(Arc::new)
        .ok_or_else(|| "SVG のデコード結果が不正です".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_local_remote_data_and_invalid_sources() {
        let base = Path::new("docs");
        assert_eq!(
            resolve_source("assets/sample.png", base),
            ImageSource::Local(PathBuf::from("docs/assets/sample.png"))
        );
        assert!(matches!(
            resolve_source("https://example.com/a.png", base),
            ImageSource::Remote(_)
        ));
        assert!(matches!(
            resolve_source("data:image/png;base64,AAAA", base),
            ImageSource::Data(_)
        ));
        assert_eq!(resolve_source("", base), ImageSource::Invalid);
        assert_eq!(resolve_source("#anchor", base), ImageSource::Invalid);
        // Protocol-relative / UNC paths and unsafe schemes never touch the FS.
        assert_eq!(
            resolve_source("//evil/share/x.png", base),
            ImageSource::Invalid
        );
        assert_eq!(
            resolve_source(r"\\server\share\x.png", base),
            ImageSource::Invalid
        );
        assert_eq!(
            resolve_source("file:///C:/Windows/System32/calc.exe", base),
            ImageSource::Invalid
        );
        assert_eq!(
            resolve_source("javascript:alert(1)", base),
            ImageSource::Invalid
        );
    }

    #[test]
    fn svg_dimensions_use_width_height_then_viewbox() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="40"></svg>"#;
        assert_eq!(svg_dimensions(svg), Some((120, 40)));
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 20"></svg>"#;
        assert_eq!(svg_dimensions(svg), Some((30, 20)));
        let svg = br#"<svg viewBox="0 0 0 0"></svg>"#;
        assert_eq!(svg_dimensions(svg), Some((300, 150)));
    }

    #[test]
    fn decodes_a_raster_image_to_the_requested_size() {
        let mut buffer = image::RgbaImage::new(8, 4);
        for pixel in buffer.pixels_mut() {
            *pixel = image::Rgba([255, 0, 0, 255]);
        }
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("encode png");
        let decoded = decode_bytes(png.get_ref(), 16, 8).expect("decode");
        assert_eq!((decoded.width(), decoded.height()), (16, 8));
        assert_eq!(decoded.pixels().len(), 16 * 8 * 4);
        assert_eq!(&decoded.pixels()[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn decodes_the_sample_svg_fixture() {
        let svg = include_bytes!("../../../fixtures/assets/sample.svg");
        assert_eq!(svg_dimensions(svg), Some((120, 80)));
        let decoded = decode_bytes(svg, 60, 40).expect("decode svg");
        assert_eq!((decoded.width(), decoded.height()), (60, 40));
        assert!(
            decoded.pixels().chunks_exact(4).any(|pixel| pixel[3] > 0),
            "SVG rasterized to a fully transparent image"
        );
    }
}
