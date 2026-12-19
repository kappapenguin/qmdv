//! Byte-bounded LRU cache for decoded images (and later math / Mermaid rasters).
//!
//! The same cache is shared by every window and every media kind (bitmap
//! images, SVG, and — from Phase 4 — LaTeX and Mermaid rasters), so the
//! process-wide media memory never exceeds the configured budget (10 MB by
//! default). The key is [`MediaKey`], an enum that keeps the image key's shape
//! while leaving room for the Phase 4 kinds without a second cache instance.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Default process-wide media cache budget (10 MB).
pub const DEFAULT_IMAGE_CACHE_BYTES: usize = 10 * 1024 * 1024;

/// Identity of one decoded image: the source file at a specific modification
/// time, decoded to a specific display size. Any of these changing produces a
/// new cache entry, so stale results from a background decoder can never be
/// shown over a newer file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageKey {
    pub path: PathBuf,
    /// Modification time in nanoseconds since the Unix epoch (0 when unknown).
    pub mtime: u64,
    /// Target display width in pixels.
    pub width: u32,
    /// Target display height in pixels.
    pub height: u32,
}

/// Key shape for a LaTeX formula raster (Phase 4).
///
/// The source is identified by a content hash rather than a path, and the
/// raster depends on the display size and palette. Defined here so Phase 4 can
/// share one 10 MB LRU with images without changing the cache API again.
///
/// For rasters produced by the Pure Rust engine `width`/`height` are the actual
/// pixel size. For KaTeX rasters from the WebView they are the *reserved box*
/// in logical pixels (see [`crate::math::web_math_key`]): layout must look the
/// entry up before the WebView reports its HiDPI canvas size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MathKey {
    pub source_hash: u64,
    pub width: u32,
    pub height: u32,
    pub dark: bool,
}

/// Key shape for a Mermaid diagram raster (Phase 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MermaidKey {
    pub source_hash: u64,
    pub width: u32,
    pub height: u32,
    pub dark: bool,
}

/// One entry of the shared media LRU.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MediaKey {
    Image(ImageKey),
    Math(MathKey),
    Mermaid(MermaidKey),
}

impl From<&ImageKey> for ImageKey {
    fn from(key: &ImageKey) -> Self {
        key.clone()
    }
}

impl From<ImageKey> for MediaKey {
    fn from(key: ImageKey) -> Self {
        MediaKey::Image(key)
    }
}

impl MediaKey {
    /// The image key inside this entry, if it is one.
    pub fn as_image(&self) -> Option<&ImageKey> {
        match self {
            MediaKey::Image(key) => Some(key),
            _ => None,
        }
    }
}

/// One decoded frame of an animated image (straight, non-premultiplied RGBA).
#[derive(Debug, Clone)]
pub struct AnimationFrame {
    pub pixels: Vec<u8>,
    /// Display duration in milliseconds (always `>= 1` for animated entries).
    pub delay_ms: u32,
}

/// A decoded, ready-to-blit RGBA image (straight, non-premultiplied alpha).
///
/// Animated GIF / WebP / APNG entries store frame 0 in `pixels` / `delay_ms`
/// and subsequent frames in `extra_frames`, so static callers pay zero
/// overhead while [`DecodedImage::byte_len`] accounts for every frame.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    delay_ms: u32,
    extra_frames: Vec<AnimationFrame>,
    total_duration_ms: u64,
}

impl DecodedImage {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Option<Self> {
        // 32-bit `usize` overflow guard: `width * height * 4` must be computed
        // checked before comparing with the actual buffer length.
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        (width > 0 && height > 0 && pixels.len() == expected).then_some(Self {
            width,
            height,
            pixels,
            delay_ms: 0,
            extra_frames: Vec::new(),
            total_duration_ms: 0,
        })
    }

    /// Build a decoded animated (or single-frame static) image from frames.
    ///
    /// Returns `None` if `frames` is empty, dimensions are zero/overflow, or
    /// any frame buffer does not match `width * height * 4`. When only one
    /// frame is given, a static image is returned.
    pub fn new_animated(width: u32, height: u32, mut frames: Vec<AnimationFrame>) -> Option<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if width == 0 || height == 0 || frames.is_empty() {
            return None;
        }
        if frames.iter().any(|frame| frame.pixels.len() != expected) {
            return None;
        }
        let first = frames.remove(0);
        if frames.is_empty() {
            return Self::new(width, height, first.pixels);
        }
        let first_delay = first.delay_ms.max(1);
        let mut total = u64::from(first_delay);
        for frame in &mut frames {
            frame.delay_ms = frame.delay_ms.max(1);
            total = total.saturating_add(u64::from(frame.delay_ms));
        }
        Some(Self {
            width,
            height,
            pixels: first.pixels,
            delay_ms: first_delay,
            extra_frames: frames,
            total_duration_ms: total,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Whether this entry has 2 or more animation frames.
    pub fn is_animated(&self) -> bool {
        !self.extra_frames.is_empty() && self.total_duration_ms > 0
    }

    /// Total number of frames (`1` for static images).
    pub fn frame_count(&self) -> usize {
        1 + self.extra_frames.len()
    }

    /// Total loop duration in milliseconds (`0` for static images).
    pub fn total_duration_ms(&self) -> u64 {
        self.total_duration_ms
    }

    /// Duration in milliseconds of frame `index`.
    pub fn frame_delay_ms(&self, index: usize) -> Option<u32> {
        if index == 0 {
            Some(self.delay_ms)
        } else {
            self.extra_frames.get(index - 1).map(|f| f.delay_ms)
        }
    }

    /// RGBA bytes of frame `index`.
    pub fn frame_pixels(&self, index: usize) -> Option<&[u8]> {
        if index == 0 {
            Some(&self.pixels)
        } else {
            self.extra_frames
                .get(index - 1)
                .map(|f| f.pixels.as_slice())
        }
    }

    /// Active frame index at `elapsed_ms` (wrapping by loop duration).
    pub fn frame_index_at(&self, elapsed_ms: u64) -> usize {
        if !self.is_animated() {
            return 0;
        }
        let mut t = elapsed_ms % self.total_duration_ms;
        if t < u64::from(self.delay_ms) {
            return 0;
        }
        t -= u64::from(self.delay_ms);
        for (i, frame) in self.extra_frames.iter().enumerate() {
            let d = u64::from(frame.delay_ms);
            if t < d {
                return i + 1;
            }
            t -= d;
        }
        self.extra_frames.len()
    }

    /// RGBA bytes of the frame visible at `elapsed_ms`.
    pub fn pixels_at(&self, elapsed_ms: u64) -> &[u8] {
        let index = self.frame_index_at(elapsed_ms);
        self.frame_pixels(index).unwrap_or(&self.pixels)
    }

    /// Milliseconds remaining until the next animation frame transition.
    /// Returns `None` for static images.
    pub fn next_frame_delay_ms(&self, elapsed_ms: u64) -> Option<u64> {
        if !self.is_animated() {
            return None;
        }
        let mut t = elapsed_ms % self.total_duration_ms;
        if t < u64::from(self.delay_ms) {
            return Some((u64::from(self.delay_ms) - t).max(1));
        }
        t -= u64::from(self.delay_ms);
        for frame in &self.extra_frames {
            let d = u64::from(frame.delay_ms);
            if t < d {
                return Some((d - t).max(1));
            }
            t -= d;
        }
        Some(1)
    }

    /// Retained heap bytes across all frames (used for cache accounting).
    pub fn byte_len(&self) -> usize {
        self.pixels.len().saturating_add(
            self.extra_frames
                .iter()
                .map(|frame| frame.pixels.len())
                .sum::<usize>(),
        )
    }
}

#[derive(Debug)]
struct Entry {
    image: Arc<DecodedImage>,
    last_used: u64,
}

/// Byte-bounded LRU cache of decoded media rasters.
#[derive(Debug)]
pub struct ImageCache {
    limit: usize,
    used: usize,
    clock: u64,
    entries: HashMap<MediaKey, Entry>,
}

impl Default for ImageCache {
    fn default() -> Self {
        Self::new(DEFAULT_IMAGE_CACHE_BYTES)
    }
}

impl ImageCache {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            used: 0,
            clock: 0,
            entries: HashMap::new(),
        }
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn used_bytes(&self) -> usize {
        self.used
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up a media entry, marking it as the most recently used entry.
    pub fn get(&mut self, key: &MediaKey) -> Option<Arc<DecodedImage>> {
        self.clock += 1;
        let clock = self.clock;
        let entry = self.entries.get_mut(key)?;
        entry.last_used = clock;
        Some(entry.image.clone())
    }

    /// Look up an image by its image-specific key.
    pub fn get_image(&mut self, key: &ImageKey) -> Option<Arc<DecodedImage>> {
        self.get(&MediaKey::Image(key.clone()))
    }

    /// Insert a media entry, evicting the least recently used entries until the
    /// byte budget is respected.
    ///
    /// Returns `false` when the image alone is larger than the whole budget; it
    /// is then not cached (the caller should show an error placeholder rather
    /// than retrying forever).
    pub fn insert(&mut self, key: MediaKey, image: Arc<DecodedImage>) -> bool {
        let bytes = image.byte_len();
        if bytes > self.limit {
            return false;
        }
        self.clock += 1;
        let clock = self.clock;
        if let Some(previous) = self.entries.remove(&key) {
            self.used = self.used.saturating_sub(previous.image.byte_len());
        }
        self.used += bytes;
        self.entries.insert(
            key,
            Entry {
                image,
                last_used: clock,
            },
        );
        while self.used > self.limit {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.used = self.used.saturating_sub(removed.image.byte_len());
            }
        }
        true
    }

    /// Insert a decoded image by its image-specific key.
    pub fn insert_image(&mut self, key: ImageKey, image: Arc<DecodedImage>) -> bool {
        self.insert(MediaKey::Image(key), image)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.used = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(byte_len: usize) -> Arc<DecodedImage> {
        // 1×N RGBA image = N*4 bytes.
        let side = (byte_len / 4).max(1) as u32;
        Arc::new(DecodedImage::new(1, side, vec![0x40; side as usize * 4]).expect("image"))
    }

    fn key(name: &str) -> ImageKey {
        ImageKey {
            path: PathBuf::from(name),
            mtime: 1,
            width: 1,
            height: 1,
        }
    }

    #[test]
    fn evicts_the_least_recently_used_entry_by_bytes() {
        let mut cache = ImageCache::new(1000);
        assert!(cache.insert_image(key("a"), image(400)));
        assert!(cache.insert_image(key("b"), image(400)));
        assert_eq!(cache.used_bytes(), 800);
        // Touch `a` so `b` is the oldest.
        assert!(cache.get_image(&key("a")).is_some());
        assert!(cache.insert_image(key("c"), image(400)));
        assert!(
            cache.get_image(&key("b")).is_none(),
            "oldest entry not evicted"
        );
        assert!(cache.get_image(&key("a")).is_some());
        assert!(cache.get_image(&key("c")).is_some());
        assert!(cache.used_bytes() <= 1000);
    }

    #[test]
    fn entries_bigger_than_the_budget_are_rejected() {
        let mut cache = ImageCache::new(512);
        assert!(!cache.insert_image(key("huge"), image(1024)));
        assert!(cache.is_empty());
        assert_eq!(cache.used_bytes(), 0);
    }

    #[test]
    fn replacing_a_key_updates_accounting() {
        let mut cache = ImageCache::new(2000);
        assert!(cache.insert_image(key("a"), image(400)));
        assert!(cache.insert_image(key("a"), image(800)));
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.used_bytes(), 800);
        assert!(cache.get_image(&key("a")).is_some());
    }

    #[test]
    fn math_and_mermaid_rasters_share_the_same_budget() {
        // Phase 4 hook: one 10 MB LRU is shared by images / math / Mermaid.
        let mut cache = ImageCache::new(1200);
        assert!(cache.insert_image(key("img"), image(400)));
        assert!(cache.insert(
            MediaKey::Math(MathKey {
                source_hash: 7,
                width: 10,
                height: 10,
                dark: false,
            }),
            image(400)
        ));
        assert!(cache.insert(
            MediaKey::Mermaid(MermaidKey {
                source_hash: 9,
                width: 20,
                height: 10,
                dark: true,
            }),
            image(400)
        ));
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.used_bytes(), 1200);
        // Touching the image evicts the oldest (math) entry, not the image.
        assert!(cache.get_image(&key("img")).is_some());
        assert!(cache.insert(
            MediaKey::Math(MathKey {
                source_hash: 11,
                width: 10,
                height: 10,
                dark: false,
            }),
            image(400)
        ));
        assert_eq!(cache.used_bytes(), 1200);
        assert!(
            cache
                .get(&MediaKey::Math(MathKey {
                    source_hash: 7,
                    width: 10,
                    height: 10,
                    dark: false,
                }))
                .is_none()
        );
        assert!(cache.get_image(&key("img")).is_some());
    }

    #[test]
    fn animated_image_tracks_frames_delays_and_total_bytes() {
        let frames = vec![
            AnimationFrame {
                pixels: vec![10; 2 * 2 * 4],
                delay_ms: 40,
            },
            AnimationFrame {
                pixels: vec![20; 2 * 2 * 4],
                delay_ms: 60,
            },
        ];
        let anim = DecodedImage::new_animated(2, 2, frames).expect("animated");
        assert!(anim.is_animated());
        assert_eq!(anim.frame_count(), 2);
        assert_eq!(anim.total_duration_ms(), 100);
        assert_eq!(anim.byte_len(), 32);
        assert_eq!(anim.frame_index_at(0), 0);
        assert_eq!(anim.frame_index_at(39), 0);
        assert_eq!(anim.frame_index_at(40), 1);
        assert_eq!(anim.frame_index_at(100), 0);
        assert_eq!(anim.pixels_at(0)[0], 10);
        assert_eq!(anim.pixels_at(50)[0], 20);
        assert_eq!(anim.next_frame_delay_ms(10), Some(30));
        assert_eq!(anim.next_frame_delay_ms(50), Some(50));

        let mut cache = ImageCache::new(48);
        assert!(cache.insert_image(key("anim"), Arc::new(anim)));
        assert_eq!(cache.used_bytes(), 32);
    }
}
