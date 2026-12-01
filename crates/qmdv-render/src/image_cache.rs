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

/// A decoded, ready-to-blit RGBA image (straight, non-premultiplied alpha).
#[derive(Debug, Clone)]
pub struct DecodedImage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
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

    /// Retained heap bytes (used for cache accounting).
    pub fn byte_len(&self) -> usize {
        self.pixels.len()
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
        assert!(cache
            .get(&MediaKey::Math(MathKey {
                source_hash: 7,
                width: 10,
                height: 10,
                dark: false,
            }))
            .is_none());
        assert!(cache.get_image(&key("img")).is_some());
    }
}
