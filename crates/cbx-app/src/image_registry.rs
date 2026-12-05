//! Bounded GPU/RAM image cache with explicit `window.drop_image` eviction across hide tiers.
//!
//! Caps thumbnail, full-preview, and transient inline images strictly in bytes so idle memory
//! stays compact and textures never leak across repeated image previews.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{Image, ImageFormat, RenderImage, Window};

/// Memory budget for list thumbnail cache (12 MiB).
pub const THUMB_BUDGET_BYTES: usize = 12 * 1024 * 1024;
/// Memory budget for full-resolution preview cache (16 MiB).
pub const PREVIEW_BUDGET_BYTES: usize = 16 * 1024 * 1024;
/// Delay before soft-evicting full previews after the main window hides (Tier-1).
pub const TIER1_PREVIEW_EVICT_AFTER: Duration = Duration::from_secs(30);
/// Delay before evicting thumbnails as well during deep idle (Tier-2).
pub const TIER2_THUMB_EVICT_AFTER: Duration = Duration::from_secs(180);

struct CachedTexture {
    image: Arc<Image>,
    bytes: usize,
}

struct BoundedImageLru {
    budget_bytes: usize,
    used_bytes: usize,
    order: VecDeque<String>,
    entries: HashMap<String, CachedTexture>,
}

impl BoundedImageLru {
    fn new(budget_bytes: usize) -> Self {
        Self {
            budget_bytes,
            used_bytes: 0,
            order: VecDeque::new(),
            entries: HashMap::new(),
        }
    }

    fn get(&mut self, key: &str) -> Option<Arc<Image>> {
        let img = self.entries.get(key).map(|e| Arc::clone(&e.image))?;
        self.touch(key);
        Some(img)
    }

    fn insert(&mut self, key: String, bytes: Vec<u8>, format: ImageFormat) -> Arc<Image> {
        let byte_len = bytes.len();
        let image = Arc::new(Image::from_bytes(format, bytes));
        if let Some(prev) = self.entries.remove(&key) {
            self.used_bytes = self.used_bytes.saturating_sub(prev.bytes);
        }
        self.order.retain(|k| k != &key);
        self.order.push_back(key.clone());
        self.used_bytes = self.used_bytes.saturating_add(byte_len);
        self.entries.insert(
            key,
            CachedTexture {
                image: Arc::clone(&image),
                bytes: byte_len,
            },
        );
        self.evict_over_budget();
        image
    }

    fn touch(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == key)
            && let Some(item) = self.order.remove(pos)
        {
            self.order.push_back(item);
        }
    }

    fn evict_over_budget(&mut self) {
        while self.used_bytes > self.budget_bytes && self.order.len() > 1 {
            if let Some(oldest) = self.order.pop_front()
                && let Some(removed) = self.entries.remove(&oldest)
            {
                self.used_bytes = self.used_bytes.saturating_sub(removed.bytes);
            }
        }
    }

    fn clear(&mut self) -> usize {
        let reclaimed = self.used_bytes;
        self.entries.clear();
        self.order.clear();
        self.used_bytes = 0;
        reclaimed
    }
}

/// Manages decoded image caches and tracks explicit GPU render-image handles for clean disposal.
pub struct GpuImageRegistry {
    thumbs: BoundedImageLru,
    previews: BoundedImageLru,
    gpu_handles: Vec<Arc<RenderImage>>,
    hidden_since: Option<Instant>,
    tier1_cleared: bool,
    tier2_cleared: bool,
}

impl Default for GpuImageRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuImageRegistry {
    pub fn new() -> Self {
        Self {
            thumbs: BoundedImageLru::new(THUMB_BUDGET_BYTES),
            previews: BoundedImageLru::new(PREVIEW_BUDGET_BYTES),
            gpu_handles: Vec::new(),
            hidden_since: None,
            tier1_cleared: false,
            tier2_cleared: false,
        }
    }

    pub fn get_thumb(&mut self, key: &str) -> Option<Arc<Image>> {
        self.thumbs.get(key)
    }

    pub fn put_thumb(&mut self, key: String, png_bytes: Vec<u8>) -> Arc<Image> {
        self.thumbs.insert(key, png_bytes, ImageFormat::Png)
    }

    pub fn get_preview(&mut self, key: &str) -> Option<Arc<Image>> {
        self.previews.get(key)
    }

    pub fn mark_visible(&mut self) {
        self.hidden_since = None;
        self.tier1_cleared = false;
        self.tier2_cleared = false;
    }

    pub fn mark_hidden(&mut self, now: Instant) -> Instant {
        self.hidden_since = Some(now);
        self.tier1_cleared = false;
        self.tier2_cleared = false;
        now + TIER1_PREVIEW_EVICT_AFTER
    }

    fn run_due_cpu_evictions(&mut self, now: Instant) -> (bool, Option<Instant>) {
        let Some(since) = self.hidden_since else {
            return (false, None);
        };
        let elapsed = now.saturating_duration_since(since);
        let mut drop_gpu = false;
        if !self.tier1_cleared && elapsed >= TIER1_PREVIEW_EVICT_AFTER {
            self.previews.clear();
            drop_gpu = true;
            self.tier1_cleared = true;
        }
        if !self.tier2_cleared && elapsed >= TIER2_THUMB_EVICT_AFTER {
            self.thumbs.clear();
            self.tier2_cleared = true;
        }
        let next = if !self.tier1_cleared {
            Some(since + TIER1_PREVIEW_EVICT_AFTER)
        } else if !self.tier2_cleared {
            Some(since + TIER2_THUMB_EVICT_AFTER)
        } else {
            None
        };
        (drop_gpu, next)
    }

    pub fn run_due_evictions(&mut self, now: Instant, window: &mut Window) -> Option<Instant> {
        let (drop_gpu, next) = self.run_due_cpu_evictions(now);
        if drop_gpu {
            self.drop_gpu_handles(window);
        }
        next
    }

    pub fn put_preview(&mut self, key: String, png_bytes: Vec<u8>) -> Arc<Image> {
        self.previews.insert(key, png_bytes, ImageFormat::Png)
    }

    /// Tier-0 soft reclaim: drops full-resolution previews & GPU handles while keeping thumbnails
    /// warm for fast re-open until the Tier-2 deep-idle deadline fires.
    pub fn clear_previews_only(&mut self, window: &mut Window) -> usize {
        self.drop_gpu_handles(window);
        self.previews.clear()
    }

    pub fn clear_cached_images(&mut self, window: &mut Window) -> usize {
        self.drop_gpu_handles(window);
        self.previews.clear() + self.thumbs.clear()
    }

    pub fn drop_gpu_handles(&mut self, window: &mut Window) {
        for handle in self.gpu_handles.drain(..) {
            let _ = window.drop_image(handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_lru_strictly_respects_memory_budget() {
        let mut lru = BoundedImageLru::new(1024);
        lru.insert("a".to_owned(), vec![1u8; 600], ImageFormat::Png);
        lru.insert("b".to_owned(), vec![2u8; 600], ImageFormat::Png);
        assert!(lru.used_bytes <= 1024);
        assert!(lru.get("a").is_none());
        assert!(lru.get("b").is_some());
    }

    #[test]
    fn hidden_eviction_chain_advances_from_tier1_to_tier2_then_completes() {
        let mut reg = GpuImageRegistry::new();
        reg.put_thumb("t1".to_owned(), vec![1u8; 128]);
        reg.put_preview("p1".to_owned(), vec![2u8; 256]);

        let t0 = Instant::now();
        let d1 = reg.mark_hidden(t0);
        assert_eq!(d1, t0 + TIER1_PREVIEW_EVICT_AFTER);

        // Before Tier-1 deadline: nothing evicted, next deadline remains Tier-1.
        let (drop_gpu_early, next_early) = reg.run_due_cpu_evictions(t0 + Duration::from_secs(10));
        assert!(!drop_gpu_early);
        assert_eq!(next_early, Some(d1));
        assert!(reg.get_preview("p1").is_some());
        assert!(reg.get_thumb("t1").is_some());

        // At Tier-1 deadline: previews cleared, thumbs kept, next deadline is Tier-2.
        let (drop_gpu_t1, next_t2) = reg.run_due_cpu_evictions(d1);
        assert!(drop_gpu_t1);
        assert_eq!(next_t2, Some(t0 + TIER2_THUMB_EVICT_AFTER));
        assert!(reg.get_preview("p1").is_none());
        assert!(reg.get_thumb("t1").is_some());

        // At Tier-2 deadline: thumbnails cleared too, eviction chain finishes.
        let (drop_gpu_t2, done) = reg.run_due_cpu_evictions(t0 + TIER2_THUMB_EVICT_AFTER);
        assert!(!drop_gpu_t2);
        assert_eq!(done, None);
        assert!(reg.get_thumb("t1").is_none());
    }
}
