//! Image sources, synchronous header probing and asynchronous decoding.
//!
//! Layout must know an image's *final* size before the pixels are available
//! (otherwise the placeholder would shift the document when decoding
//! finishes), so headers are probed synchronously while the actual decode is
//! handed to a worker thread. Remote URLs are never fetched; they render as a
//! placeholder.
//!
//! # Memory and I/O guards
//!
//! * Decoding is limited by [`MAX_DECODE_CONCURRENCY`] worker lanes (the app
//!   owns the threads; [`DecodeScheduler`] distributes requests).
//! * Raster images are validated from the header before the pixel buffer is
//!   allocated ([`MAX_SOURCE_PIXELS`], width/height and peak-allocation
//!   limits). Decoding resizes before converting to RGBA where possible, so a
//!   24 MP RGB image peaks below 128 MB instead of 168 MB.
//! * SVG parsing never reads external resources (`<image href="file://…">`,
//!   UNC paths or URLs are ignored) and the rasterization target is bounded.
//! * Per-file metadata (`mtime`/size) and header probe results are cached, so
//!   a redraw does not hit the filesystem once per image per frame.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use qmdv_core::links::{classify_link, LinkTarget};

use crate::image_cache::{
    DecodedImage, ImageCache, ImageKey, MathKey, MediaKey, MermaidKey, DEFAULT_IMAGE_CACHE_BYTES,
};
use image::ImageDecoder as _;

/// Largest bitmap we are willing to decode (24 MP). The decoded result is
/// resized to the display size, but this guard keeps a hostile/huge file from
/// blowing the process memory budget.
pub const MAX_SOURCE_PIXELS: u64 = 24_000_000;

/// Peak allocation budget for one decode (128 MB).
pub const MAX_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;

/// Strict width/height limit for image headers.
pub const MAX_IMAGE_DIMENSION: u32 = 20_000;

/// Upper bound on the entries kept in the dimension/failure caches.
pub const MAX_CACHE_ENTRIES: usize = 256;

/// Upper bound on cached file identities (`path -> mtime/size`).
pub const MAX_IDENTITY_ENTRIES: usize = 1024;

/// How many image decodes may run at the same time.
pub const MAX_DECODE_CONCURRENCY: usize = 2;

/// Largest SVG source file that is parsed (raw bytes kept in memory).
pub const MAX_SVG_BYTES: u64 = 8 * 1024 * 1024;

/// Largest per-side raster target accepted for a Mermaid / SVG render. The
/// Mermaid path reserves at most 4096 px; anything larger is rejected before a
/// pixmap is allocated.
pub const MAX_SVG_RASTER_DIMENSION: u32 = 4096;

/// Upper bound on remembered WebView failure keys (bounded, like the other
/// bookkeeping maps).
pub const MAX_WEB_FAILED_KEYS: usize = 512;

/// Re-read file metadata at most once per second per path.
const META_TTL_MS: u64 = 1_000;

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

/// One image decode job for the app's worker threads.
#[derive(Debug, Clone)]
pub struct ImageRequest {
    pub key: ImageKey,
    pub source: ImageSource,
    /// Cache generation at request time; a result from an older generation
    /// (after "clear cache") must be dropped instead of re-inserted.
    pub generation: u64,
}

/// Pure round-robin lane assignment for the bounded decode workers.
///
/// The app owns [`MAX_DECODE_CONCURRENCY`] worker threads, each with its own
/// queue, and uses this to distribute requests. Keeping the policy here makes
/// the concurrency bound unit-testable without spawning threads.
#[derive(Debug, Clone)]
pub struct DecodeScheduler {
    lanes: usize,
    next: usize,
}

impl Default for DecodeScheduler {
    fn default() -> Self {
        Self::new(MAX_DECODE_CONCURRENCY)
    }
}

impl DecodeScheduler {
    pub fn new(lanes: usize) -> Self {
        Self {
            lanes: lanes.max(1),
            next: 0,
        }
    }

    pub fn lanes(&self) -> usize {
        self.lanes
    }

    /// Lane for the next request (round robin, never out of range).
    pub fn lane(&mut self) -> usize {
        let lane = self.next % self.lanes;
        self.next = self.next.wrapping_add(1);
        lane
    }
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

/// A small insertion-order-bounded map (least recently used first out).
#[derive(Debug)]
struct BoundedMap<K, V> {
    limit: usize,
    clock: u64,
    entries: HashMap<K, (V, u64)>,
}

impl<K: Eq + Hash + Clone, V> BoundedMap<K, V> {
    fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            clock: 0,
            entries: HashMap::new(),
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.clock = 0;
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn get(&mut self, key: &K) -> Option<&V> {
        self.clock += 1;
        let clock = self.clock;
        let entry = self.entries.get_mut(key)?;
        entry.1 = clock;
        Some(&entry.0)
    }

    fn peek(&self, key: &K) -> Option<&V> {
        self.entries.get(key).map(|entry| &entry.0)
    }

    fn contains_key(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    fn insert(&mut self, key: K, value: V) {
        self.clock += 1;
        let clock = self.clock;
        self.entries.insert(key, (value, clock));
        while self.entries.len() > self.limit {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }
}

/// Cached identity of a local file (its metadata lookup is rate-limited).
#[derive(Debug, Clone, Copy)]
struct LocalId {
    mtime: u64,
    size: u64,
    checked_at: u64,
}

#[derive(Debug)]
struct Bookkeeping {
    cache: ImageCache,
    pending: HashSet<ImageKey>,
    /// Bumped by [`SharedImages::clear`]. Decode results carry the generation
    /// they were requested under and are ignored when it is stale.
    generation: u64,
    /// `(path, mtime, size)` -> natural dimensions.
    dimensions: BoundedMap<(PathBuf, u64, u64), (u32, u32)>,
    failures: BoundedMap<ImageKey, String>,
    identities: BoundedMap<PathBuf, LocalId>,
    /// The shared WebView could not be created: never queue engine requests.
    web_unavailable: bool,
    /// Web-view keys whose render failed *after* being issued. Layout uses
    /// these to stop re-requesting a doomed key and fall back to Pure Rust.
    mermaid_web_failed: BoundedMap<MermaidKey, ()>,
    math_web_failed: BoundedMap<MathKey, ()>,
}

/// Process-wide media cache + decode bookkeeping, shared by every window.
#[derive(Clone)]
pub struct SharedImages {
    inner: Arc<Mutex<Bookkeeping>>,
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
            inner: Arc::new(Mutex::new(Bookkeeping {
                cache: ImageCache::new(limit),
                pending: HashSet::new(),
                generation: 0,
                dimensions: BoundedMap::new(MAX_CACHE_ENTRIES),
                failures: BoundedMap::new(MAX_CACHE_ENTRIES),
                identities: BoundedMap::new(MAX_IDENTITY_ENTRIES),
                web_unavailable: false,
                mermaid_web_failed: BoundedMap::new(MAX_WEB_FAILED_KEYS),
                math_web_failed: BoundedMap::new(MAX_WEB_FAILED_KEYS),
            })),
        }
    }

    /// Whether two handles share the same cache/bookkeeping (used to avoid
    /// throwing away cached layout when `sync_media` runs again).
    pub fn is_same_cache(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub fn cache_used_bytes(&self) -> usize {
        self.inner
            .lock()
            .map(|book| book.cache.used_bytes())
            .unwrap_or(0)
    }

    pub fn cached(&self, key: &ImageKey) -> Option<Arc<DecodedImage>> {
        self.inner.lock().ok()?.cache.get_image(key)
    }

    /// Look up a rasterized formula (shared 10 MB LRU with images).
    pub fn cached_math(&self, key: &MathKey) -> Option<Arc<DecodedImage>> {
        self.inner.lock().ok()?.cache.get(&MediaKey::Math(*key))
    }

    /// Store a rasterized formula in the shared 10 MB LRU.
    ///
    /// Returns `false` when the raster alone exceeds the whole budget (the
    /// formula is then simply re-rendered on demand).
    pub fn insert_math(&self, key: MathKey, image: Arc<DecodedImage>) -> bool {
        self.inner
            .lock()
            .map(|mut book| book.cache.insert(MediaKey::Math(key), image))
            .unwrap_or(false)
    }

    /// Look up a rasterized Mermaid diagram (shared 10 MB LRU with images and
    /// math rasters).
    pub fn cached_mermaid(&self, key: &MermaidKey) -> Option<Arc<DecodedImage>> {
        self.inner.lock().ok()?.cache.get(&MediaKey::Mermaid(*key))
    }

    /// Store a rasterized Mermaid diagram in the shared 10 MB LRU.
    pub fn insert_mermaid(&self, key: MermaidKey, image: Arc<DecodedImage>) -> bool {
        self.inner
            .lock()
            .map(|mut book| book.cache.insert(MediaKey::Mermaid(key), image))
            .unwrap_or(false)
    }

    /// Record that the shared WebView is not available at all. Layout stops
    /// queueing mermaid.js / KaTeX requests until the process restarts.
    pub fn mark_web_unavailable(&self) {
        if let Ok(mut book) = self.inner.lock() {
            book.web_unavailable = true;
        }
    }

    /// Whether engine requests must not be queued (no usable WebView).
    pub fn web_unavailable(&self) -> bool {
        self.inner
            .lock()
            .map(|book| book.web_unavailable)
            .unwrap_or(false)
    }

    /// Record that the WebView could not render this diagram. The key is never
    /// requested again; layout falls back to the Pure Rust / code block path.
    pub fn mark_mermaid_web_failed(&self, key: MermaidKey) {
        if let Ok(mut book) = self.inner.lock() {
            book.mermaid_web_failed.insert(key, ());
        }
    }

    /// Whether this diagram's WebView render already failed.
    pub fn mermaid_web_failed(&self, key: &MermaidKey) -> bool {
        self.inner
            .lock()
            .map(|book| book.mermaid_web_failed.peek(key).is_some())
            .unwrap_or(false)
    }

    /// Record that the WebView could not render this formula.
    pub fn mark_math_web_failed(&self, key: MathKey) {
        if let Ok(mut book) = self.inner.lock() {
            book.math_web_failed.insert(key, ());
        }
    }

    /// Whether this formula's KaTeX render already failed.
    pub fn math_web_failed(&self, key: &MathKey) -> bool {
        self.inner
            .lock()
            .map(|book| book.math_web_failed.peek(key).is_some())
            .unwrap_or(false)
    }

    /// Drop every cached raster, pending decode and failure/dimension entry.
    ///
    /// Used by the settings panel's "clear cache" action; the WebView failure
    /// markers are reset too so Mermaid/KaTeX are retried.
    pub fn clear(&self) {
        if let Ok(mut book) = self.inner.lock() {
            book.generation = book.generation.wrapping_add(1);
            book.cache.clear();
            book.pending.clear();
            book.dimensions.clear();
            book.failures.clear();
            book.identities.clear();
            book.mermaid_web_failed.clear();
            book.math_web_failed.clear();
            book.web_unavailable = false;
        }
    }

    /// Number of cached media entries (images + math, diagnostics / tests).
    pub fn cached_media_count(&self) -> usize {
        self.inner.lock().map(|book| book.cache.len()).unwrap_or(0)
    }

    fn identity(&self, path: &Path) -> Result<(u64, u64), String> {
        let now = now_ms();
        if let Ok(mut book) = self.inner.lock() {
            if let Some(id) = book.identities.get(&path.to_path_buf()) {
                if now.saturating_sub(id.checked_at) < META_TTL_MS {
                    return Ok((id.mtime, id.size));
                }
            }
        }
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
        let size = metadata.len();
        if let Ok(mut book) = self.inner.lock() {
            book.identities.insert(
                path.to_path_buf(),
                LocalId {
                    mtime,
                    size,
                    checked_at: now,
                },
            );
        }
        Ok((mtime, size))
    }

    /// Synchronously probe an image's natural pixel size (header only).
    pub fn probe(&self, source: &ImageSource) -> Result<(u32, u32), String> {
        let (path, mtime, size) = match source {
            ImageSource::Local(path) => {
                let (mtime, size) = self.identity(path)?;
                (path.clone(), mtime, size)
            }
            ImageSource::Remote(_) => return Err("remote".to_owned()),
            ImageSource::Data(_) => return Err("data-uri".to_owned()),
            ImageSource::Invalid => return Err("invalid".to_owned()),
        };
        let key = (path.clone(), mtime, size);
        if let Ok(mut book) = self.inner.lock() {
            if let Some(dimensions) = book.dimensions.get(&key) {
                return Ok(*dimensions);
            }
        }
        let dimensions = probe_file_dimensions(&path, size)?;
        if let Ok(mut book) = self.inner.lock() {
            book.dimensions.insert(key, dimensions);
        }
        Ok(dimensions)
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
                let (mtime, _) = self.identity(path)?;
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
    ///
    /// Cache lookup, pending insertion and failure lookup happen under one
    /// lock, so two frames can never queue the same decode twice.
    pub fn request_decode(
        &self,
        source: &ImageSource,
        width: u32,
        height: u32,
    ) -> Option<ImageRequest> {
        let key = self.key_for(source, width, height).ok()?;
        let mut book = self.inner.lock().ok()?;
        if book.cache.get_image(&key).is_some() {
            return None;
        }
        if book.failures.contains_key(&key) {
            return None;
        }
        if !book.pending.insert(key.clone()) {
            return None;
        }
        Some(ImageRequest {
            key,
            source: source.clone(),
            generation: book.generation,
        })
    }

    /// Record the outcome of a background decode (current generation).
    pub fn finish(&self, key: ImageKey, result: Result<Arc<DecodedImage>, String>) {
        let generation = self.inner.lock().map(|book| book.generation).unwrap_or(0);
        self.finish_with_generation(generation, key, result);
    }

    /// Record the outcome of a background decode that was requested under
    /// `generation`.
    ///
    /// If [`SharedImages::clear`] ran while the decode was in flight the result
    /// is stale: dropping it keeps the cleared LRU empty. The pending marker is
    /// left alone because it may belong to a newer decode of the same key.
    pub fn finish_with_generation(
        &self,
        generation: u64,
        key: ImageKey,
        result: Result<Arc<DecodedImage>, String>,
    ) {
        let Ok(mut book) = self.inner.lock() else {
            return;
        };
        if book.generation != generation {
            return;
        }
        book.pending.remove(&key);
        match result {
            Ok(image) => {
                if !book.cache.insert_image(key.clone(), image) {
                    book.failures.insert(key, "画像が大きすぎます".to_owned());
                }
            }
            Err(reason) => {
                book.failures.insert(key, reason);
            }
        }
    }

    pub fn failure(&self, key: &ImageKey) -> Option<String> {
        self.inner.lock().ok()?.failures.peek(key).cloned()
    }

    /// Number of cached header probe results (diagnostics / tests).
    pub fn cached_dimension_count(&self) -> usize {
        self.inner
            .lock()
            .map(|book| book.dimensions.len())
            .unwrap_or(0)
    }

    /// Number of remembered decode failures (diagnostics / tests).
    pub fn cached_failure_count(&self) -> usize {
        self.inner
            .lock()
            .map(|book| book.failures.len())
            .unwrap_or(0)
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

fn probe_file_dimensions(path: &Path, size: u64) -> Result<(u32, u32), String> {
    if is_svg_path(path) {
        if size > MAX_SVG_BYTES {
            return Err("SVG が大きすぎます".to_owned());
        }
        let data = std::fs::read(path).map_err(|error| error.to_string())?;
        return svg_dimensions(&data).ok_or_else(|| "SVG のサイズを取得できません".to_owned());
    }
    let mut reader = image::ImageReader::open(path)
        .map_err(|error| error.to_string())?
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    reader.limits(dimension_limits());
    reader.into_dimensions().map_err(|error| error.to_string())
}

/// Resource limits applied to every decoder.
fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    limits
}

/// Header-only limits (no allocation budget needed).
fn dimension_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = None;
    limits
}

/// Approximate bytes one pixel occupies in the decoder's output buffer.
fn bytes_per_pixel(color: image::ColorType) -> u64 {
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
fn check_source_size(width: u32, height: u32, color: image::ColorType) -> Result<(), String> {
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
    let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0);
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
    // Header probe first: dimensions and the decoder's native color type are
    // known before any pixel buffer is allocated.
    let mut probe = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    probe.limits(dimension_limits());
    let decoder = probe.into_decoder().map_err(|error| error.to_string())?;
    let (source_width, source_height) = decoder.dimensions();
    let color = decoder.color_type();
    check_source_size(source_width, source_height, color)?;
    drop(decoder);

    let mut reader = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    reader.limits(decode_limits());
    let decoded = reader.decode().map_err(|error| error.to_string())?;
    let pixels = resize_to_rgba(decoded, width, height)?;
    DecodedImage::new(width, height, pixels)
        .map(Arc::new)
        .ok_or_else(|| "デコード結果のサイズが不正です".to_owned())
}

/// Resize a decoded image to `width × height` and return straight RGBA bytes.
///
/// 8-bit RGB/RGBA images are resized *before* the RGBA conversion so a large
/// source only ever holds one full-size buffer.
fn resize_to_rgba(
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

fn fit_image<P>(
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

fn strip_bom(data: &[u8]) -> &[u8] {
    data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data)
}

fn looks_like_svg(data: &[u8]) -> bool {
    let data = strip_bom(data);
    let prefix = &data[..data.len().min(512)];
    let text = String::from_utf8_lossy(prefix);
    let trimmed = text.trim_start();
    trimmed.starts_with("<svg")
        || trimmed.starts_with("<?xml")
        || trimmed.starts_with("<!DOCTYPE svg")
        || trimmed.starts_with("<!--")
}

/// svg options that never touch the filesystem or the network.
fn svg_options() -> usvg::Options<'static> {
    svg_options_inner(true)
}

/// svg options for untrusted engine output (mermaid.js): neither string nor
/// `data:` image references are resolved, so `<image href="data:…">` cannot be
/// used as an image bomb.
fn svg_options_no_images() -> usvg::Options<'static> {
    svg_options_inner(false)
}

fn svg_options_inner(allow_data: bool) -> usvg::Options<'static> {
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
fn svg_fontdb() -> std::sync::Arc<fontdb::Database> {
    static DB: std::sync::OnceLock<std::sync::Arc<fontdb::Database>> = std::sync::OnceLock::new();
    DB.get_or_init(|| {
        // Reuse the viewer's Japanese-first database (Chinese-only faces are
        // dropped, generic families point at JP fonts) so SVG `<text>` that
        // plays fallback picks Japanese glyph shapes too.
        std::sync::Arc::new(crate::fonts::system_font_database())
    })
    .clone()
}

fn decode_svg(data: &[u8], width: u32, height: u32) -> Result<Arc<DecodedImage>, String> {
    check_raster_target(width, height)?;
    let data = strip_bom(data);
    let tree =
        usvg::Tree::from_data(data, &svg_options()).map_err(|error| format!("SVG: {error}"))?;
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
    // alpha. Un-premultiply in place (the pixmap's buffer is moved out, never
    // copied) to keep the peak at the target raster size.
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

/// Bound the rasterization target of an SVG (defence in depth: layout scales
/// images down to the viewport, but `decode_bytes` is public).
fn check_raster_target(width: u32, height: u32) -> Result<(), String> {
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

/// Stable content hash used for media keys (Phase 4 math/Mermaid).
pub fn content_hash(parts: &[&[u8]]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for part in parts {
        part.hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_drops_every_cached_raster() {
        let images = SharedImages::new(4096);
        let key = MathKey {
            source_hash: 1,
            width: 1,
            height: 1,
            dark: false,
        };
        let raster = Arc::new(DecodedImage::new(1, 1, vec![255, 255, 255, 255]).expect("image"));
        assert!(images.insert_math(key, raster));
        assert_eq!(images.cached_media_count(), 1);
        images.clear();
        assert_eq!(images.cached_media_count(), 0);
        assert!(images.cached_math(&key).is_none());
    }

    #[test]
    fn stale_decode_results_do_not_repopulate_a_cleared_cache() {
        let images = SharedImages::new(4096);
        let key = ImageKey {
            path: PathBuf::from("stale.png"),
            mtime: 1,
            width: 1,
            height: 1,
        };
        let old_generation = images.inner.lock().map(|book| book.generation).unwrap_or(0);
        images.clear();
        let raster = Arc::new(DecodedImage::new(1, 1, vec![255, 255, 255, 255]).expect("image"));
        // The decode was requested before the clear: its result is stale.
        images.finish_with_generation(old_generation, key.clone(), Ok(raster));
        assert_eq!(images.cached_media_count(), 0);
        assert!(images.cached(&key).is_none());

        // A result from the current generation is accepted normally.
        let current = images.inner.lock().map(|book| book.generation).unwrap_or(0);
        let raster = Arc::new(DecodedImage::new(1, 1, vec![0, 0, 0, 255]).expect("image"));
        images.finish_with_generation(current, key.clone(), Ok(raster));
        assert!(images.cached(&key).is_some());
        assert_eq!(images.cached_media_count(), 1);
    }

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
        // A UTF-8 BOM must not hide the root element.
        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(br#"<svg width="64" height="32"></svg>"#);
        assert_eq!(svg_dimensions(&with_bom), Some((64, 32)));
        assert!(looks_like_svg(&with_bom));
    }

    #[test]
    fn decodes_a_raster_image_to_the_requested_size() {
        let png = red_png(8, 4);
        let decoded = decode_bytes(&png, 16, 8).expect("decode");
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

    fn red_png(width: u32, height: u32) -> Vec<u8> {
        let mut buffer = image::RgbaImage::new(width, height);
        for pixel in buffer.pixels_mut() {
            *pixel = image::Rgba([255, 0, 0, 255]);
        }
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("encode png");
        png.into_inner()
    }

    #[test]
    fn oversized_headers_are_rejected_before_decoding() {
        // A 1×1 PNG whose IHDR claims 50,000 × 50,000 pixels (2.5 G pixels >
        // the 24 MP limit). The header alone must reject it, without ever
        // allocating a pixel buffer.
        let mut png = red_png(1, 1);
        // IHDR starts at byte 8: length(4) type(4) width(4) height(4) …
        png[16..20].copy_from_slice(&50_000u32.to_be_bytes());
        png[20..24].copy_from_slice(&50_000u32.to_be_bytes());
        let crc = png_crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
        assert!(
            decode_bytes(&png, 10, 10).is_err(),
            "huge header must fail before decoding"
        );
        // The same guard applies to the peak-allocation check for 16-bit RGBA.
        assert!(check_source_size(24_000_000, 1, image::ColorType::Rgba16).is_err());
        assert!(check_source_size(8_000, 4_000, image::ColorType::Rgb8).is_err());
        assert!(check_source_size(8_000, 3_000, image::ColorType::Rgb8).is_ok());
    }

    /// CRC-32/ISO-HDLC (the PNG chunk checksum).
    fn png_crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    #[test]
    fn a_24mp_rgb_decode_peaks_below_the_memory_budget() {
        // 6000 × 4000 RGB: one 72 MB source buffer + a display-sized RGBA
        // conversion — well under the 128 MB decode budget.
        let peak = decode_peak_bytes(6_000, 4_000, image::ColorType::Rgb8);
        assert!(peak <= MAX_DECODE_ALLOC_BYTES, "peak {peak}");
        assert!(peak < 96 * 1024 * 1024);
        assert!(decode_peak_bytes(6_000, 4_000, image::ColorType::Rgba8) <= MAX_DECODE_ALLOC_BYTES);
        // 16-bit RGBA at 24 MP needs two full-size buffers; reject it.
        assert!(decode_peak_bytes(6_000, 4_000, image::ColorType::Rgba16) > MAX_DECODE_ALLOC_BYTES);
    }

    #[test]
    fn decode_scheduler_never_uses_more_lanes_than_the_limit() {
        assert_eq!(MAX_DECODE_CONCURRENCY, 2);
        let mut scheduler = DecodeScheduler::default();
        assert_eq!(scheduler.lanes(), 2);
        let mut counts = [0usize; MAX_DECODE_CONCURRENCY];
        for _ in 0..5 {
            let lane = scheduler.lane();
            assert!(lane < MAX_DECODE_CONCURRENCY);
            counts[lane] += 1;
        }
        assert_eq!(counts, [3, 2], "requests are distributed round robin");
        // A zero lane count still yields a valid lane.
        let mut scheduler = DecodeScheduler::new(0);
        assert_eq!(scheduler.lane(), 0);
    }

    #[test]
    fn svg_external_image_references_are_ignored() {
        // `<image href="file:///…">` must not be read. The renderer still
        // produces a (transparent where the image would be) raster.
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="20" height="10">
            <rect width="20" height="10" fill="#00ff00"/>
            <image href="file:///C:/Windows/win.ini" x="0" y="0" width="20" height="10"/>
            <image xlink:href="\\server\share\x.png" x="0" y="0" width="20" height="10"/>
            <image href="https://example.com/x.png" x="0" y="0" width="20" height="10"/>
        </svg>"##;
        let decoded = decode_bytes(svg, 20, 10).expect("decode svg");
        assert_eq!((decoded.width(), decoded.height()), (20, 10));
        // The green rectangle is visible; the external images contributed
        // nothing (and were never opened).
        let pixel = &decoded.pixels()[..4];
        assert_eq!(pixel, &[0, 255, 0, 255], "unexpected pixel: {pixel:?}");
    }

    #[test]
    fn svg_raster_targets_are_bounded() {
        let svg = br#"<svg width="10" height="10"></svg>"#;
        assert!(decode_bytes(svg, 20_000, 20_000).is_err());
        assert!(decode_bytes(svg, 0, 10).is_err());
    }

    #[test]
    fn duplicate_decode_requests_are_merged_while_pending() {
        let dir = std::env::temp_dir().join(format!(
            "qmdv-shared-images-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("tiny.png");
        std::fs::write(&path, red_png(2, 2)).expect("write png");
        let shared = SharedImages::new(1024 * 1024);
        let source = ImageSource::Local(path.clone());
        let (width, height) = shared.probe(&source).expect("probe");
        assert_eq!((width, height), (2, 2));
        let first = shared
            .request_decode(&source, 2, 2)
            .expect("first request is queued");
        assert!(
            shared.request_decode(&source, 2, 2).is_none(),
            "a pending decode was queued twice"
        );
        let image = decode_image(&first).expect("decode");
        shared.finish(first.key.clone(), Ok(image));
        assert!(shared.cached(&first.key).is_some());
        assert!(
            shared.request_decode(&source, 2, 2).is_none(),
            "a cached image was requested again"
        );
        // Failure entries are remembered, so a broken image is not retried on
        // every frame.
        let failed_key = shared.key_for(&source, 3, 3).expect("key");
        shared.finish(failed_key.clone(), Err("broken".to_owned()));
        assert_eq!(shared.failure(&failed_key).as_deref(), Some("broken"));
        assert!(
            shared.request_decode(&source, 3, 3).is_none(),
            "a failed decode was requested again"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn dimension_and_failure_caches_are_bounded() {
        let shared = SharedImages::new(1024);
        // Directly exercise the bounded maps through the handle's internals.
        {
            let mut book = shared.inner.lock().expect("lock");
            for index in 0..(MAX_CACHE_ENTRIES + 40) {
                book.dimensions.insert(
                    (PathBuf::from(format!("p{index}")), 1, 1),
                    (index as u32, 1),
                );
                book.failures.insert(
                    ImageKey {
                        path: PathBuf::from(format!("f{index}")),
                        mtime: 1,
                        width: 1,
                        height: 1,
                    },
                    "x".to_owned(),
                );
            }
        }
        assert_eq!(shared.cached_dimension_count(), MAX_CACHE_ENTRIES);
        assert_eq!(shared.cached_failure_count(), MAX_CACHE_ENTRIES);
    }

    #[test]
    fn engine_svg_data_images_are_never_decoded() {
        // A 1×1 transparent PNG embedded as a data URI: mermaid.js output must
        // not be able to smuggle an image bomb through `render_svg`.
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==" width="10" height="10"/></svg>"##;
        let image = render_svg(svg, 10, 10).expect("render");
        assert_eq!((image.width(), image.height()), (10, 10));
        assert!(
            image.pixels().chunks_exact(4).all(|pixel| pixel[3] == 0),
            "the data URI image was rasterized"
        );
    }

    #[test]
    fn render_svg_rejects_oversized_targets() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>"#;
        assert!(render_svg(svg, MAX_SVG_RASTER_DIMENSION + 1, 10).is_err());
        assert!(render_svg(svg, 10, MAX_SVG_RASTER_DIMENSION + 1).is_err());
        assert!(render_svg(svg, 0, 10).is_err());
    }
}
