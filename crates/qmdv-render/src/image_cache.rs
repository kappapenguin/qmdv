//! Byte-bounded LRU cache for decoded images (and SVG rasterizations).
//!
//! The same cache is shared by every window and every image kind (bitmap
//! images, SVG, and later math / Mermaid rasters), so the process-wide image
//! memory never exceeds the configured budget (10 MB by default).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Default process-wide image cache budget (10 MB).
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

/// A decoded, ready-to-blit RGBA image (straight, non-premultiplied alpha).
#[derive(Debug, Clone)]
pub struct DecodedImage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl DecodedImage {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Option<Self> {
        let expected = width as usize * height as usize * 4;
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

/// Byte-bounded LRU cache of decoded images.
#[derive(Debug)]
pub struct ImageCache {
    limit: usize,
    used: usize,
    clock: u64,
    entries: HashMap<ImageKey, Entry>,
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

    /// Look up an image, marking it as the most recently used entry.
    pub fn get(&mut self, key: &ImageKey) -> Option<Arc<DecodedImage>> {
        self.clock += 1;
        let clock = self.clock;
        let entry = self.entries.get_mut(key)?;
        entry.last_used = clock;
        Some(entry.image.clone())
    }

    /// Insert an image, evicting the least recently used entries until the
    /// byte budget is respected.
    ///
    /// Returns `false` when the image alone is larger than the whole budget; it
    /// is then not cached (the caller should show an error placeholder rather
    /// than retrying forever).
    pub fn insert(&mut self, key: ImageKey, image: Arc<DecodedImage>) -> bool {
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
        assert!(cache.insert(key("a"), image(400)));
        assert!(cache.insert(key("b"), image(400)));
        assert_eq!(cache.used_bytes(), 800);
        // Touch `a` so `b` is the oldest.
        assert!(cache.get(&key("a")).is_some());
        assert!(cache.insert(key("c"), image(400)));
        assert!(cache.get(&key("b")).is_none(), "oldest entry not evicted");
        assert!(cache.get(&key("a")).is_some());
        assert!(cache.get(&key("c")).is_some());
        assert!(cache.used_bytes() <= 1000);
    }

    #[test]
    fn entries_bigger_than_the_budget_are_rejected() {
        let mut cache = ImageCache::new(512);
        assert!(!cache.insert(key("huge"), image(1024)));
        assert!(cache.is_empty());
        assert_eq!(cache.used_bytes(), 0);
    }

    #[test]
    fn replacing_a_key_updates_accounting() {
        let mut cache = ImageCache::new(2000);
        assert!(cache.insert(key("a"), image(400)));
        assert!(cache.insert(key("a"), image(800)));
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.used_bytes(), 800);
        assert!(cache.get(&key("a")).is_some());
    }
}
