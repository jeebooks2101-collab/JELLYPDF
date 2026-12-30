use crate::config::MemoryProfile;
use crate::engine::RenderedFrame;
use lru::LruCache;
use std::collections::HashSet;
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageCacheKey {
    pub tab_id: u64,
    pub page_index: usize,
    /// Scale quantized to integer percentage (e.g. `150` = 1.50x) for clean coalescing.
    pub scale_percent: u32,
    pub rotation: u16,
}

impl PageCacheKey {
    pub fn new(tab_id: u64, page_index: usize, scale: f32, rotation: u16) -> Self {
        Self {
            tab_id,
            page_index,
            scale_percent: (scale.clamp(0.1, 8.0) * 100.0).round() as u32,
            rotation: ((rotation / 90) * 90) % 360,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThumbCacheKey {
    pub tab_id: u64,
    pub page_index: usize,
    pub width_px: u32,
    pub rotation: u16,
}

impl ThumbCacheKey {
    pub fn new(tab_id: u64, page_index: usize, width_px: u32, rotation: u16) -> Self {
        Self {
            tab_id,
            page_index,
            width_px,
            rotation: ((rotation / 90) * 90) % 360,
        }
    }
}

pub trait TabScopedKey {
    fn tab_id(&self) -> u64;
}

impl TabScopedKey for PageCacheKey {
    fn tab_id(&self) -> u64 {
        self.tab_id
    }
}

impl TabScopedKey for ThumbCacheKey {
    fn tab_id(&self) -> u64 {
        self.tab_id
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub page_bytes: usize,
    pub page_budget_bytes: usize,
    pub page_entries: usize,
    pub page_hits: u64,
    pub page_misses: u64,
    pub page_evictions: u64,
    pub thumb_bytes: usize,
    pub thumb_budget_bytes: usize,
    pub thumb_entries: usize,
    pub thumb_hits: u64,
    pub thumb_misses: u64,
    pub thumb_evictions: u64,
}

impl CacheStats {
    pub fn total_bytes(&self) -> usize {
        self.page_bytes.saturating_add(self.thumb_bytes)
    }

    pub fn total_mb(&self) -> f32 {
        self.total_bytes() as f32 / (1024.0 * 1024.0)
    }

    pub fn total_budget_mb(&self) -> f32 {
        (self.page_budget_bytes.saturating_add(self.thumb_budget_bytes)) as f32 / (1024.0 * 1024.0)
    }
}

struct CachedEntry {
    frame: Arc<RenderedFrame>,
    byte_len: usize,
}

/// Byte-budgeted LRU cache storing RGBA8 pixel buffers.
pub struct LruByteCache<K>
where
    K: Eq + Hash + Copy + TabScopedKey,
{
    map: LruCache<K, CachedEntry>,
    budget_bytes: usize,
    used_bytes: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl<K> LruByteCache<K>
where
    K: Eq + Hash + Copy + TabScopedKey,
{
    pub fn new(budget_bytes: usize) -> Self {
        let cap = NonZeroUsize::new(4096).expect("non-zero");
        Self {
            map: LruCache::new(cap),
            budget_bytes: budget_bytes.max(1024),
            used_bytes: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    pub fn get(&mut self, key: &K) -> Option<Arc<RenderedFrame>> {
        if let Some(entry) = self.map.get(key) {
            self.hits += 1;
            Some(Arc::clone(&entry.frame))
        } else {
            self.misses += 1;
            None
        }
    }

    pub fn contains(&self, key: &K) -> bool {
        self.map.contains(key)
    }

    pub fn insert(&mut self, key: K, frame: Arc<RenderedFrame>) {
        let byte_len = frame.byte_len();
        if byte_len > self.budget_bytes {
            // Single frame exceeds budget; still drop stale entries and skip caching oversized blob.
            self.evict_until(0);
            self.evictions += 1;
            return;
        }

        if let Some(old) = self.map.pop(&key) {
            self.used_bytes = self.used_bytes.saturating_sub(old.byte_len);
        }

        let target = self.budget_bytes.saturating_sub(byte_len);
        self.evict_until(target);

        if let Some((_, displaced)) = self.map.push(key, CachedEntry { frame, byte_len }) {
            self.used_bytes = self.used_bytes.saturating_sub(displaced.byte_len);
            self.evictions += 1;
        }
        self.used_bytes = self.used_bytes.saturating_add(byte_len);
    }

    pub fn set_budget(&mut self, new_budget: usize) {
        self.budget_bytes = new_budget.max(1024);
        self.evict_until(self.budget_bytes);
    }

    pub fn evict_tab(&mut self, tab_id: u64) -> usize {
        let keys_to_remove: Vec<K> = self
            .map
            .iter()
            .filter_map(|(k, _)| if k.tab_id() == tab_id { Some(*k) } else { None })
            .collect();
        let removed = keys_to_remove.len();
        for key in keys_to_remove {
            if let Some(entry) = self.map.pop(&key) {
                self.used_bytes = self.used_bytes.saturating_sub(entry.byte_len);
                self.evictions += 1;
            }
        }
        removed
    }

    pub fn retain_at_most_for_tab(&mut self, tab_id: u64, keep: usize) -> usize {
        let mut keys: Vec<K> = self
            .map
            .iter()
            .filter_map(|(k, _)| if k.tab_id() == tab_id { Some(*k) } else { None })
            .collect();
        if keys.len() <= keep {
            return 0;
        }
        let drop_count = keys.len() - keep;
        let to_drop = keys.split_off(keep);
        let _ = keys;
        for key in to_drop {
            if let Some(entry) = self.map.pop(&key) {
                self.used_bytes = self.used_bytes.saturating_sub(entry.byte_len);
                self.evictions += 1;
            }
        }
        drop_count
    }

    pub fn clear(&mut self) {
        let count = self.map.len() as u64;
        self.map.clear();
        self.used_bytes = 0;
        self.evictions += count;
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    fn evict_until(&mut self, max_bytes: usize) {
        while self.used_bytes > max_bytes {
            let Some((_, oldest)) = self.map.pop_lru() else {
                self.used_bytes = 0;
                break;
            };
            self.used_bytes = self.used_bytes.saturating_sub(oldest.byte_len);
            self.evictions += 1;
        }
    }
}

/// Unified cache coordinator managing full pages and thumbnails under the active memory profile.
pub struct CacheManager {
    profile: MemoryProfile,
    pub pages: LruByteCache<PageCacheKey>,
    pub thumbs: LruByteCache<ThumbCacheKey>,
}

impl CacheManager {
    pub fn new(profile: MemoryProfile) -> Self {
        Self {
            profile,
            pages: LruByteCache::new(profile.page_cache_budget_bytes()),
            thumbs: LruByteCache::new(profile.thumbnail_cache_budget_bytes()),
        }
    }

    pub fn profile(&self) -> MemoryProfile {
        self.profile
    }

    pub fn set_profile(&mut self, profile: MemoryProfile) {
        self.profile = profile;
        self.pages.set_budget(profile.page_cache_budget_bytes());
        self.thumbs.set_budget(profile.thumbnail_cache_budget_bytes());
    }

    pub fn evict_tab(&mut self, tab_id: u64) {
        self.pages.evict_tab(tab_id);
        self.thumbs.evict_tab(tab_id);
    }

    /// Unloads off-screen pages and thumbnails belonging to inactive tabs per the active profile.
    pub fn trim_inactive_tabs(&mut self, active_tab_id: Option<u64>, inactive_oldest_first: &[u64]) {
        let keep_pages = self.profile.inactive_tab_retained_pages();
        let max_warm = self.profile.max_warm_inactive_tabs();

        let warm_start = inactive_oldest_first.len().saturating_sub(max_warm);
        let cold_tabs: HashSet<u64> = inactive_oldest_first[..warm_start].iter().copied().collect();

        for &tab_id in inactive_oldest_first {
            if Some(tab_id) == active_tab_id {
                continue;
            }
            if cold_tabs.contains(&tab_id) {
                self.pages.evict_tab(tab_id);
                self.thumbs.evict_tab(tab_id);
            } else {
                self.pages.retain_at_most_for_tab(tab_id, keep_pages);
            }
        }
    }

    pub fn clear_all(&mut self) {
        self.pages.clear();
        self.thumbs.clear();
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            page_bytes: self.pages.used_bytes(),
            page_budget_bytes: self.pages.budget_bytes(),
            page_entries: self.pages.len(),
            page_hits: self.pages.hits,
            page_misses: self.pages.misses,
            page_evictions: self.pages.evictions,
            thumb_bytes: self.thumbs.used_bytes(),
            thumb_budget_bytes: self.thumbs.budget_bytes(),
            thumb_entries: self.thumbs.len(),
            thumb_hits: self.thumbs.hits,
            thumb_misses: self.thumbs.misses,
            thumb_evictions: self.thumbs.evictions,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_frame(bytes: usize) -> Arc<RenderedFrame> {
        let side = ((bytes / 4).max(1) as f64).sqrt().ceil() as u32;
        Arc::new(RenderedFrame {
            width: side,
            height: 1,
            rgba: vec![255u8; bytes],
        })
    }

    #[test]
    fn lru_evicts_oldest_when_budget_exceeded() {
        let mut cache: LruByteCache<PageCacheKey> = LruByteCache::new(1024);
        let k1 = PageCacheKey::new(1, 0, 1.0, 0);
        let k2 = PageCacheKey::new(1, 1, 1.0, 0);
        let k3 = PageCacheKey::new(1, 2, 1.0, 0);

        cache.insert(k1, make_frame(400));
        cache.insert(k2, make_frame(400));
        // Touch k1 so k2 becomes least-recently used
        assert!(cache.get(&k1).is_some());

        cache.insert(k3, make_frame(400));
        assert!(cache.contains(&k1));
        assert!(cache.contains(&k3));
        assert!(!cache.contains(&k2));
        assert_eq!(cache.used_bytes(), 800);
        assert!(cache.evictions >= 1);
    }

    #[test]
    fn evict_tab_removes_only_target_tab() {
        let mut mgr = CacheManager::new(MemoryProfile::Balanced);
        let a = PageCacheKey::new(10, 0, 1.0, 0);
        let b = PageCacheKey::new(20, 0, 1.0, 0);
        mgr.pages.insert(a, make_frame(400));
        mgr.pages.insert(b, make_frame(400));

        mgr.evict_tab(10);
        assert!(!mgr.pages.contains(&a));
        assert!(mgr.pages.contains(&b));
    }

    #[test]
    fn ultra_low_profile_unloads_all_inactive_tabs() {
        let mut mgr = CacheManager::new(MemoryProfile::UltraLow);
        let active = PageCacheKey::new(1, 0, 1.0, 0);
        let inactive = PageCacheKey::new(2, 0, 1.0, 0);
        mgr.pages.insert(active, make_frame(400));
        mgr.pages.insert(inactive, make_frame(400));
        mgr.thumbs
            .insert(ThumbCacheKey::new(2, 0, 120, 0), make_frame(200));

        mgr.trim_inactive_tabs(Some(1), &[2]);
        assert!(mgr.pages.contains(&active));
        assert!(!mgr.pages.contains(&inactive));
        assert!(mgr.thumbs.is_empty());
    }

    #[test]
    fn lowering_profile_budget_triggers_eviction() {
        let mut cache: LruByteCache<PageCacheKey> = LruByteCache::new(2048);
        for p in 0..4 {
            cache.insert(PageCacheKey::new(1, p, 1.0, 0), make_frame(400));
        }
        assert_eq!(cache.used_bytes(), 1600);
        cache.set_budget(1024);
        assert!(cache.used_bytes() <= 1024);
    }
}
