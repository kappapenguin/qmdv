//! Image sources, synchronous header probing and asynchronous decoding.
//!
//! Layout must know an image's *final* size before the pixels are available
//! (otherwise the placeholder would shift the document when decoding
//! finishes), so headers are probed synchronously while the actual decode is
//! handed to a worker thread. Remote URLs are only resolved and decoded by
//! the app's background workers; this crate stays network-free and stores the
//! resulting natural dimensions + decoded rasters in [`SharedImages`].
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
use std::time::{Instant, UNIX_EPOCH};

use qmdv_core::links::{LinkTarget, classify_link};
use qmdv_core::tree::path_key;

use crate::image_cache::{
    DEFAULT_IMAGE_CACHE_BYTES, DecodedImage, ImageCache, ImageKey, MathKey, MediaKey, MermaidKey,
};

mod decode;
mod probe;
#[cfg(test)]
mod tests;

pub use self::decode::{
    decode_bytes, decode_bytes_status, decode_image, decode_image_bytes, decode_image_bytes_status,
    decode_image_status, render_svg,
};
pub use self::probe::{
    decode_peak_bytes, image_data_url, is_iso_bmff_image_bytes, is_webview_image_bytes,
    is_webview_image_path, probe_image_bytes, svg_dimensions, webview_image_dimensions,
    webview_image_mime,
};

use self::decode::decode_raster_bytes;
use self::probe::{file_header_is_webview, is_webview_image_url, probe_file_dimensions};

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

/// Sentinel modification time used for remote image cache keys (URL-keyed).
pub const REMOTE_MTIME: u64 = 0;

/// Maximum pixel count of one decoded remote image (keeps a single RGBA
/// raster comfortably within the shared 10 MB LRU budget).
pub const MAX_REMOTE_DECODE_PIXELS: u64 = 2_500_000;

/// Largest source byte size handed to the shared WebView as a `data:` URL
/// (matches the remote image download cap).
pub const MAX_WEBVIEW_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// Largest raster edge requested from the shared WebView image rasterizer.
pub const WEBVIEW_IMAGE_MAX_EDGE: u32 = MAX_SVG_RASTER_DIMENSION;

/// Largest raster pixel count requested from the shared WebView image
/// rasterizer (consistent with the 10 MB shared LRU image budget).
pub const WEBVIEW_IMAGE_MAX_PIXELS: u64 = MAX_REMOTE_DECODE_PIXELS;

/// How long a transient remote-network failure (timeout / DNS / 5xx) is
/// remembered before layout retries the fetch. Permanent failures (4xx,
/// invalid format, blocked URL) stay cached until an explicit cache clear.
pub const REMOTE_FAILURE_TTL_MS: u64 = 10_000;

/// Maximum number of frames retained for one decoded animation.
pub const MAX_ANIMATION_FRAMES: usize = 120;

/// Maximum total RGBA bytes retained across all frames of one animation
/// (6 MiB, leaving room in the shared 10 MiB LRU cache).
pub const MAX_ANIMATION_BYTES: usize = 6 * 1024 * 1024;

/// Browser-safe minimum delay (ms) for very short non-zero frame delays.
pub const MIN_ANIMATION_DELAY_MS: u32 = 20;

/// Default delay (ms) used when a frame reports `0..=10` ms (matches browsers).
pub const DEFAULT_ANIMATION_DELAY_MS: u32 = 100;

/// Clamp a raw frame delay to a browser-safe millisecond duration.
pub fn clamp_frame_delay_ms(raw_ms: u64) -> u32 {
    if raw_ms <= 10 {
        DEFAULT_ANIMATION_DELAY_MS
    } else if raw_ms < u64::from(MIN_ANIMATION_DELAY_MS) {
        MIN_ANIMATION_DELAY_MS
    } else {
        raw_ms.min(10_000) as u32
    }
}

/// Re-read file metadata at most once per second per path.
const META_TTL_MS: u64 = 1_000;

/// Missing/stat-failed probe failures expire quickly so a file created or
/// restored later recovers without an explicit invalidation or restart.
pub(super) const MISSING_PROBE_TTL_MS: u64 = 500;

/// Marker prefixed to a decode error caused by a transient filesystem I/O
/// failure (lock, permission, unreadable file) rather than malformed image
/// data. The background worker round-trips errors as a plain `String`, so the
/// marker preserves that distinction across the boundary.
pub(super) const TRANSIENT_IO_PREFIX: char = '\u{1}';

pub(super) fn transient_io_error(error: &std::io::Error) -> String {
    format!("{TRANSIENT_IO_PREFIX}{error}")
}

/// Where an image comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    /// A local file (resolved against the document directory).
    Local(PathBuf),
    /// An `http(s)` URL fetched asynchronously by the app (never in layout).
    Remote(String),
    /// A `data:` URI (currently unsupported).
    Data(String),
    /// Empty or unusable destination.
    Invalid,
}

/// Normalize a remote image URL for cache/dimension lookups.
fn remote_url_key(url: &str) -> String {
    url.trim().to_owned()
}

/// Build the canonical cache key for a remote image. `mtime = 0` is the remote
/// sentinel and the URL is stored in `path` so all map operations agree.
fn remote_image_key(url: &str, width: u32, height: u32) -> ImageKey {
    ImageKey {
        path: PathBuf::from(remote_url_key(url)),
        mtime: REMOTE_MTIME,
        width,
        height,
    }
}

/// Bound a remote image's decode target to a 4096 px side and 2.5 MP (10 MB
/// RGBA), preserving its aspect ratio. The layout uses the same canonical size
/// for cache keys, so the fetched raster matches the next redraw's lookup.
pub fn remote_decode_size(natural: (u32, u32)) -> (u32, u32) {
    let (width, height) = natural;
    if width == 0 || height == 0 {
        return (width.max(1), height.max(1));
    }
    let max_side = MAX_SVG_RASTER_DIMENSION as f64;
    let mut scale = 1.0f64;
    if f64::from(width) > max_side {
        scale = scale.min(max_side / f64::from(width));
    }
    if f64::from(height) > max_side {
        scale = scale.min(max_side / f64::from(height));
    }
    let pixels = f64::from(width) * f64::from(height);
    if pixels > MAX_REMOTE_DECODE_PIXELS as f64 {
        scale = scale.min((MAX_REMOTE_DECODE_PIXELS as f64 / pixels).sqrt());
    }
    let width = (f64::from(width) * scale)
        .round()
        .clamp(1.0, f64::from(MAX_SVG_RASTER_DIMENSION)) as u32;
    let height = (f64::from(height) * scale)
        .round()
        .clamp(1.0, f64::from(MAX_SVG_RASTER_DIMENSION)) as u32;
    (width, height)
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
    // Protocol-relative, UNC, mixed-slash, and device paths must never be
    // probed: `fs::metadata` would start an SMB request. Other schemes are not
    // local images either.
    let bytes = url.as_bytes();
    if bytes.len() >= 2 && matches!(bytes[0], b'/' | b'\\') && matches!(bytes[1], b'/' | b'\\') {
        return ImageSource::Invalid;
    }
    match classify_link(url, base_dir) {
        LinkTarget::File(path) => ImageSource::Local(path),
        // `http://` / `https://` are handled above; all other external schemes
        // (`file://`, `mailto:`, custom app schemes) are never image sources.
        LinkTarget::External(_) | LinkTarget::Anchor(_) | LinkTarget::None => ImageSource::Invalid,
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

/// Outcome of a decode attempt: either pixels are ready or the format is only
/// decodable by the OS WebView fallback (AVIF/HEIC/CUR …).
#[derive(Debug, Clone)]
pub enum ImageDecodeStatus {
    /// Pure-Rust decoded RGBA image.
    Decoded(Arc<DecodedImage>),
    /// The bytes are a recognized image format that the Pure-Rust decoders do
    /// not support (e.g. AVIF / HEIC / HEIF / CUR); the app must rasterize them
    /// through the shared WebView.
    NeedsWebView,
}

/// A WebView fallback request for an image whose format is not decodable by
/// the Pure-Rust `image` crate / resvg.
#[derive(Debug, Clone)]
pub struct ImageWebRequest {
    pub key: ImageKey,
    pub source: ImageSource,
    /// Probed natural dimensions when already known (remote images may still
    /// be `(0, 0)` until the fetch/probe completes).
    pub natural: (u32, u32),
    /// Cache generation at request time (stale results are dropped).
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
    /// Whether `http(s)` remote images should be requested/rendered.
    pub load_remote_images: bool,
}

impl MediaContext {
    pub fn new(base_dir: PathBuf, images: SharedImages) -> Self {
        Self {
            base_dir,
            images,
            load_remote_images: true,
        }
    }

    pub fn with_load_remote_images(
        base_dir: PathBuf,
        images: SharedImages,
        load_remote_images: bool,
    ) -> Self {
        Self {
            base_dir,
            images,
            load_remote_images,
        }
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

    fn remove(&mut self, key: &K) {
        self.entries.remove(key);
    }

    fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        self.entries.retain(|key, _| keep(key));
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

/// One remembered header-probe failure and when it expires (if at all).
#[derive(Debug, Clone)]
struct ProbeCacheEntry {
    reason: String,
    /// `None` for corrupt files keyed by `(mtime, size)` (editing changes the
    /// key); `Some(deadline)` for transient I/O / stat failures so a temporary
    /// lock or unreadable file recovers once it expires.
    expires_at_ms: Option<u64>,
}

/// One remembered decode failure and when it expires (if at all).
#[derive(Debug, Clone)]
struct FailureCacheEntry {
    reason: String,
    /// `None` for malformed-image / oversized failures keyed by `(path,
    /// mtime, size, target)`; `Some(deadline)` for transient I/O failures so a
    /// temporary lock or unreadable file can be retried.
    expires_at_ms: Option<u64>,
}

impl FailureCacheEntry {
    fn permanent(reason: String) -> Self {
        Self {
            reason,
            expires_at_ms: None,
        }
    }

    fn from_reason(reason: String, now: u64) -> Self {
        match reason.strip_prefix(TRANSIENT_IO_PREFIX) {
            Some(message) => Self {
                reason: message.to_owned(),
                expires_at_ms: Some(now.saturating_add(MISSING_PROBE_TTL_MS)),
            },
            None => Self::permanent(reason),
        }
    }

    fn is_expired(&self, now: u64) -> bool {
        self.expires_at_ms
            .is_some_and(|expires_at| now >= expires_at)
    }
}

/// Why a header probe failed: I/O errors are transient and cached only for
/// [`MISSING_PROBE_TTL_MS`]; decode/format errors are permanent for the current
/// `(mtime, size)` key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ProbeFailure {
    Io(String),
    Invalid(String),
}

impl ProbeFailure {
    fn into_cache(self, now: u64) -> ProbeCacheEntry {
        match self {
            ProbeFailure::Io(reason) => ProbeCacheEntry {
                reason,
                expires_at_ms: Some(now.saturating_add(MISSING_PROBE_TTL_MS)),
            },
            ProbeFailure::Invalid(reason) => ProbeCacheEntry {
                reason,
                expires_at_ms: None,
            },
        }
    }
}

#[derive(Debug)]
struct Bookkeeping {
    cache: ImageCache,
    pending: HashSet<ImageKey>,
    /// Bumped by [`SharedImages::clear`]. Decode results carry the generation
    /// they were requested under and are ignored when it is stale.
    generation: u64,
    /// `(path_key, mtime, size)` -> natural dimensions.
    dimensions: BoundedMap<(String, u64, u64), (u32, u32)>,
    /// Normalized remote URL -> natural dimensions (populated after the app's
    /// background worker fetches and probes the image bytes).
    remote_dimensions: BoundedMap<String, (u32, u32)>,
    /// `(path_key, mtime, size)` -> probe failure. Missing/stat-failed paths
    /// use the `(u64::MAX, u64::MAX)` sentinel identity and expire after
    /// [`MISSING_PROBE_TTL_MS`]; transient I/O failures expire after the same
    /// TTL, while decode/format failures stay cached until the file changes.
    probe_failures: BoundedMap<(String, u64, u64), ProbeCacheEntry>,
    failures: BoundedMap<ImageKey, FailureCacheEntry>,
    identities: BoundedMap<String, LocalId>,
    /// The shared WebView could not be created: never queue engine requests.
    web_unavailable: bool,
    /// Web-view keys whose render failed *after* being issued. Layout uses
    /// these to stop re-requesting a doomed key and fall back to Pure Rust.
    mermaid_web_failed: BoundedMap<MermaidKey, ()>,
    math_web_failed: BoundedMap<MathKey, ()>,
    /// Pending WebView image fallback requests drained by the app.
    web_image_requests: Vec<ImageWebRequest>,
    /// Monotonic epoch used to compute active animation frame indices.
    anim_epoch: Instant,
    /// Animated image keys currently visible in the last rendered frame(s).
    visible_animations: HashSet<ImageKey>,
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
                remote_dimensions: BoundedMap::new(MAX_CACHE_ENTRIES),
                probe_failures: BoundedMap::new(MAX_CACHE_ENTRIES),
                failures: BoundedMap::new(MAX_CACHE_ENTRIES),
                identities: BoundedMap::new(MAX_IDENTITY_ENTRIES),
                web_unavailable: false,
                mermaid_web_failed: BoundedMap::new(MAX_WEB_FAILED_KEYS),
                math_web_failed: BoundedMap::new(MAX_WEB_FAILED_KEYS),
                web_image_requests: Vec::new(),
                anim_epoch: Instant::now(),
                visible_animations: HashSet::new(),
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

    /// Drain the WebView image fallback requests queued by layout/decoding.
    pub fn take_webview_image_requests(&self) -> Vec<ImageWebRequest> {
        self.inner
            .lock()
            .map(|mut book| std::mem::take(&mut book.web_image_requests))
            .unwrap_or_default()
    }

    /// Alias for [`SharedImages::take_webview_image_requests`].
    pub fn take_image_web_requests(&self) -> Vec<ImageWebRequest> {
        self.take_webview_image_requests()
    }

    /// Current cache generation (for guarding async WebView results).
    pub fn generation(&self) -> u64 {
        self.inner.lock().map(|book| book.generation).unwrap_or(0)
    }

    /// Record a successful WebView rasterization of a fallback image.
    ///
    /// The returned PNG is decoded and resized to the request's target size
    /// (`key.width × key.height`; remote URL keys are normalized through
    /// [`remote_decode_size`]) and stored in the shared 10 MB LRU cache.
    /// `natural_w` / `natural_h` update the remote natural-dimension cache so
    /// the next layout can size remote images by their real aspect ratio.
    pub fn finish_webview_image_success(
        &self,
        key: impl Into<ImageKey>,
        natural_w: u32,
        natural_h: u32,
        png_bytes: impl AsRef<[u8]>,
    ) -> bool {
        let key = key.into();
        let Ok(mut book) = self.inner.lock() else {
            return false;
        };
        book.pending.remove(&key);
        let is_remote = key.mtime == REMOTE_MTIME;
        let target_key = if is_remote {
            if natural_w == 0 || natural_h == 0 {
                book.failures.insert(
                    key.clone(),
                    FailureCacheEntry::permanent("画像サイズが不正です".to_owned()),
                );
                return false;
            }
            let url = key.path.to_string_lossy().into_owned();
            let normalized = remote_url_key(&url);
            book.remote_dimensions
                .insert(normalized.clone(), (natural_w, natural_h));
            let (width, height) = remote_decode_size((natural_w, natural_h));
            remote_image_key(&normalized, width, height)
        } else {
            key.clone()
        };
        let record_failure = |book: &mut Bookkeeping, reason: String| {
            let entry = FailureCacheEntry::permanent(reason);
            if is_remote && target_key != key {
                book.failures.insert(target_key.clone(), entry.clone());
            }
            book.failures.insert(key.clone(), entry);
        };
        if target_key.width == 0 || target_key.height == 0 {
            record_failure(&mut book, "画像サイズが不正です".to_owned());
            return false;
        }
        let decoded = decode_raster_bytes(png_bytes.as_ref(), target_key.width, target_key.height);
        match decoded {
            Ok(image) => {
                if book.cache.insert_image(target_key.clone(), image) {
                    book.failures.remove(&target_key);
                    book.failures.remove(&key);
                    true
                } else {
                    record_failure(&mut book, "画像が大きすぎます".to_owned());
                    false
                }
            }
            Err(reason) => {
                record_failure(
                    &mut book,
                    format!("WebView 画像のデコードに失敗しました: {reason}"),
                );
                false
            }
        }
    }

    /// Record a failed WebView rasterization/fallback for an image. The
    /// failure is remembered so layout does not loop requesting the same key.
    pub fn finish_webview_image_failure(
        &self,
        key: impl Into<ImageKey>,
        reason: impl Into<String>,
    ) -> bool {
        let key = key.into();
        let Ok(mut book) = self.inner.lock() else {
            return false;
        };
        book.pending.remove(&key);
        book.failures
            .insert(key, FailureCacheEntry::permanent(reason.into()));
        true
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
            book.remote_dimensions.clear();
            book.probe_failures.clear();
            book.failures.clear();
            book.identities.clear();
            book.mermaid_web_failed.clear();
            book.math_web_failed.clear();
            book.web_image_requests.clear();
            book.visible_animations.clear();
            book.web_unavailable = false;
        }
    }

    /// Elapsed animation clock in milliseconds relative to this cache's epoch.
    pub fn animation_elapsed_ms(&self, now: Instant) -> u64 {
        self.inner
            .lock()
            .map(|book| now.saturating_duration_since(book.anim_epoch).as_millis() as u64)
            .unwrap_or(0)
    }

    /// Replace the set of animated image keys currently visible on screen.
    pub fn set_visible_animations(&self, keys: impl IntoIterator<Item = ImageKey>) {
        if let Ok(mut book) = self.inner.lock() {
            book.visible_animations.clear();
            for key in keys {
                book.visible_animations.insert(key);
            }
        }
    }

    /// Mark an animated image key as visible for deadline scheduling.
    pub fn mark_visible_animation(&self, key: ImageKey) {
        if let Ok(mut book) = self.inner.lock() {
            book.visible_animations.insert(key);
        }
    }

    /// Clear the visible animated image set (call when no animated images are shown).
    pub fn clear_visible_animations(&self) {
        if let Ok(mut book) = self.inner.lock() {
            book.visible_animations.clear();
        }
    }

    /// Next instant when any currently visible animated image transitions to its
    /// next frame, or `None` when only static images (or none) are visible.
    pub fn next_animation_deadline(&self, now: Instant) -> Option<Instant> {
        let mut book = self.inner.lock().ok()?;
        if book.visible_animations.is_empty() {
            return None;
        }
        let elapsed_ms = now.saturating_duration_since(book.anim_epoch).as_millis() as u64;
        let keys: Vec<ImageKey> = book.visible_animations.iter().cloned().collect();
        let mut min_delay: Option<u64> = None;
        let mut stale = Vec::new();
        for key in keys {
            match book.cache.get_image(&key) {
                Some(image) if image.is_animated() => {
                    if let Some(delay) = image.next_frame_delay_ms(elapsed_ms) {
                        min_delay = Some(min_delay.map_or(delay, |cur| cur.min(delay)));
                    }
                }
                _ => stale.push(key),
            }
        }
        for key in stale {
            book.visible_animations.remove(&key);
        }
        min_delay.map(|ms| now + std::time::Duration::from_millis(ms.max(1)))
    }

    /// Number of cached media entries (images + math, diagnostics / tests).
    pub fn cached_media_count(&self) -> usize {
        self.inner.lock().map(|book| book.cache.len()).unwrap_or(0)
    }

    /// Remember the natural dimensions of a fetched remote image.
    pub fn set_remote_dimensions(&self, url: &str, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if let Ok(mut book) = self.inner.lock() {
            book.remote_dimensions
                .insert(remote_url_key(url), (width, height));
        }
    }

    /// Natural dimensions of a remote image, if its fetch already succeeded.
    pub fn remote_dimensions(&self, url: &str) -> Option<(u32, u32)> {
        self.inner
            .lock()
            .ok()?
            .remote_dimensions
            .peek(&remote_url_key(url))
            .copied()
    }

    /// Record a successful remote fetch + decode. Stores the natural
    /// dimensions (so the next layout can size the image from its real aspect
    /// ratio) and the decoded raster under the canonical URL-keyed cache key.
    pub fn finish_remote_success(
        &self,
        generation: u64,
        request_key: &ImageKey,
        url: &str,
        natural: (u32, u32),
        image: Arc<DecodedImage>,
    ) {
        let Ok(mut book) = self.inner.lock() else {
            return;
        };
        if book.generation != generation {
            return;
        }
        book.pending.remove(request_key);
        if natural.0 == 0 || natural.1 == 0 {
            book.failures.insert(
                request_key.clone(),
                FailureCacheEntry::permanent("画像サイズが不正です".to_owned()),
            );
            return;
        }
        let normalized = remote_url_key(url);
        book.remote_dimensions.insert(normalized.clone(), natural);
        let (width, height) = remote_decode_size(natural);
        let key = remote_image_key(&normalized, width, height);
        if !book.cache.insert_image(key.clone(), image) {
            book.failures.insert(
                key,
                FailureCacheEntry::permanent("画像が大きすぎます".to_owned()),
            );
        } else {
            book.failures.remove(&key);
        }
    }

    /// Record a failed remote fetch/decode. Network/timeout failures get a
    /// short TTL; permanent failures (4xx / invalid format / blocked URL)
    /// stay cached until [`SharedImages::clear`].
    pub fn finish_remote_failure(
        &self,
        generation: u64,
        request_key: &ImageKey,
        transient: bool,
        reason: String,
    ) {
        let Ok(mut book) = self.inner.lock() else {
            return;
        };
        if book.generation != generation {
            return;
        }
        book.pending.remove(request_key);
        let entry = if transient {
            FailureCacheEntry {
                reason,
                expires_at_ms: Some(now_ms().saturating_add(REMOTE_FAILURE_TTL_MS)),
            }
        } else {
            FailureCacheEntry::permanent(reason)
        };
        book.failures.insert(request_key.clone(), entry);
    }

    fn identity(&self, path: &Path) -> Result<(u64, u64), String> {
        let now = now_ms();
        let normalized = path_key(path);
        if let Ok(mut book) = self.inner.lock() {
            if let Some(id) = book.identities.get(&normalized) {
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
                normalized,
                LocalId {
                    mtime,
                    size,
                    checked_at: now,
                },
            );
        }
        Ok((mtime, size))
    }

    /// Forget the cached file identity (mtime/size) for `path`.
    ///
    /// Called after a filesystem change notification so the next probe/decode
    /// re-reads the current metadata instead of waiting for the one-second
    /// identity cache to expire. The next `key_for` will include the new mtime
    /// and therefore decode a fresh raster.
    pub fn invalidate_path(&self, path: &Path) {
        let key = path_key(path);
        if let Ok(mut book) = self.inner.lock() {
            book.identities.remove(&key);
            book.probe_failures
                .retain(|(failed_path, _, _)| failed_path != &key);
            book.failures
                .retain(|failed_key| path_key(&failed_key.path) != key);
        }
    }

    /// Drop every remembered probe/decode failure so missing/broken images are
    /// retried on the next layout pass (used when a document reloads and its
    /// embedded images may have changed).
    pub fn clear_probe_failures(&self) {
        if let Ok(mut book) = self.inner.lock() {
            book.probe_failures.clear();
            book.failures.clear();
        }
    }

    /// Synchronously probe an image's natural pixel size (header only).
    ///
    /// Successful dimensions and failures (missing/broken files, malformed
    /// SVGs, temporarily unreadable files) are cached by `(path, mtime, size)`,
    /// so a redraw never re-reads or re-parses the same broken file multiple
    /// times per frame. Transient I/O failures expire after
    /// [`MISSING_PROBE_TTL_MS`] so a file that was temporarily locked recovers.
    pub fn probe(&self, source: &ImageSource) -> Result<(u32, u32), String> {
        let path = match source {
            ImageSource::Local(path) => path,
            ImageSource::Remote(_) => return Err("remote".to_owned()),
            ImageSource::Data(_) => return Err("data-uri".to_owned()),
            ImageSource::Invalid => return Err("invalid".to_owned()),
        };
        let normalized = path_key(path);
        let missing_key = (normalized.clone(), u64::MAX, u64::MAX);
        let now = now_ms();
        if let Ok(mut book) = self.inner.lock() {
            let cached = book.probe_failures.peek(&missing_key).map(|failure| {
                (
                    failure.reason.clone(),
                    failure
                        .expires_at_ms
                        .is_some_and(|expires_at| now >= expires_at),
                )
            });
            match cached {
                Some((_, true)) => {
                    // The missing-file failure expired: re-stat the path.
                    book.probe_failures.remove(&missing_key);
                }
                Some((reason, false)) => return Err(reason),
                None => {}
            }
        }
        let (mtime, size) = match self.identity(path) {
            Ok(identity) => identity,
            Err(reason) => {
                if let Ok(mut book) = self.inner.lock() {
                    book.probe_failures.insert(
                        missing_key,
                        ProbeCacheEntry {
                            reason: reason.clone(),
                            expires_at_ms: Some(now.saturating_add(MISSING_PROBE_TTL_MS)),
                        },
                    );
                }
                return Err(reason);
            }
        };
        let key = (normalized, mtime, size);
        if let Ok(mut book) = self.inner.lock() {
            if let Some(dimensions) = book.dimensions.get(&key) {
                return Ok(*dimensions);
            }
            let cached = book.probe_failures.peek(&key).map(|failure| {
                (
                    failure.reason.clone(),
                    failure
                        .expires_at_ms
                        .is_some_and(|expires_at| now >= expires_at),
                )
            });
            match cached {
                Some((_, true)) => {
                    // A transient I/O failure expired: retry the probe.
                    book.probe_failures.remove(&key);
                }
                Some((reason, false)) => return Err(reason),
                None => {}
            }
        }
        match probe_file_dimensions(path, size) {
            Ok(dimensions) => {
                if let Ok(mut book) = self.inner.lock() {
                    book.dimensions.insert(key, dimensions);
                }
                Ok(dimensions)
            }
            Err(failure) => {
                let entry = failure.into_cache(now);
                let reason = entry.reason.clone();
                if let Ok(mut book) = self.inner.lock() {
                    book.probe_failures.insert(key, entry);
                }
                Err(reason)
            }
        }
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
            ImageSource::Remote(url) => Ok(remote_image_key(url, width, height)),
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
        let needs_webview = match source {
            ImageSource::Local(path) => {
                is_webview_image_path(path) || file_header_is_webview(path).unwrap_or(false)
            }
            ImageSource::Remote(url) => is_webview_image_url(url),
            _ => false,
        };
        let web_natural = if needs_webview {
            self.probe(source).unwrap_or((0, 0))
        } else {
            (0, 0)
        };
        let mut book = self.inner.lock().ok()?;
        if book.cache.get_image(&key).is_some() {
            return None;
        }
        let now = now_ms();
        if let Some(entry) = book.failures.peek(&key) {
            if !entry.is_expired(now) {
                return None;
            }
            book.failures.remove(&key);
        }
        if needs_webview {
            if book.web_unavailable {
                book.failures.insert(
                    key,
                    FailureCacheEntry::permanent("WebView が利用できません".to_owned()),
                );
                return None;
            }
            if !book.pending.insert(key.clone()) {
                return None;
            }
            let generation = book.generation;
            book.web_image_requests.push(ImageWebRequest {
                key,
                source: source.clone(),
                natural: web_natural,
                generation,
            });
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
                    book.failures.insert(
                        key,
                        FailureCacheEntry::permanent("画像が大きすぎます".to_owned()),
                    );
                }
            }
            Err(reason) => {
                book.failures
                    .insert(key, FailureCacheEntry::from_reason(reason, now_ms()));
            }
        }
    }

    pub fn failure(&self, key: &ImageKey) -> Option<String> {
        let mut book = self.inner.lock().ok()?;
        let now = now_ms();
        if book
            .failures
            .peek(key)
            .is_some_and(|entry| entry.is_expired(now))
        {
            book.failures.remove(key);
            return None;
        }
        book.failures.peek(key).map(|entry| entry.reason.clone())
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

    /// Number of cached header probe failures (diagnostics / tests).
    pub fn cached_probe_failure_count(&self) -> usize {
        self.inner
            .lock()
            .map(|book| book.probe_failures.len())
            .unwrap_or(0)
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

pub fn content_hash(parts: &[&[u8]]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for part in parts {
        part.hash(&mut hasher);
    }
    hasher.finish()
}
