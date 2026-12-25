// SPDX-License-Identifier: MIT

use super::*;

struct Entry {
    page: usize,
    layout: Arc<Layout>,
    bytes: usize,
}

pub(super) struct Cache {
    lru: Vec<Entry>,
    capacity: usize,
    budget: usize,
    bytes: usize,
    stats: PagerCacheStats,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            lru: Vec::new(),
            capacity: 1,
            budget: 0,
            bytes: 0,
            stats: PagerCacheStats::default(),
        }
    }
}

impl Cache {
    pub(super) fn commit_patch(&mut self, old: &[PagePlan], patch: &PagePatch) -> usize {
        let old_len = self.lru.len();
        let old_pages = old.len();
        let suffix_start = patch.suffix.as_ref().map_or(old_pages, |s| s.old_index);
        let suffix_pages = old_pages - suffix_start;
        let next_pages = patch.prefix_pages + patch.middle.len() + suffix_pages;
        self.lru.retain_mut(|entry| {
            if entry.page < patch.prefix_pages {
                return true;
            }
            if entry.page < suffix_start {
                self.bytes -= entry.bytes;
                return false;
            }
            let s = patch.suffix.as_ref().expect("suffix entry requires suffix");
            let index = next_pages - (old_pages - entry.page);
            let old_source = old[entry.page].source_start;
            let new_source = s.new_base + (old_source - s.old_base);
            if old_source != new_source {
                Arc::make_mut(&mut entry.layout).rebase_edit_page(old_source, new_source);
            }
            entry.page = index;
            true
        });
        old_len - self.lru.len()
    }

    fn evict(&mut self) {
        while self.lru.len() > self.capacity || (self.budget > 0 && self.bytes > self.budget) {
            self.bytes -= self.lru.remove(0).bytes;
        }
    }

    fn get(
        &mut self,
        page: usize,
        plans: &[PagePlan],
        snapshot: &Snapshot,
        config: &LayoutConfig,
        font: Option<&Arc<FontSet>>,
        control: Option<&Control<'_>>,
    ) -> Result<&Layout> {
        let plan = plans
            .get(page)
            .ok_or_else(|| Error::argument("Editing page out of range"))?;
        self.stats.requests += 1;
        if let Some(i) = self.lru.iter().position(|e| e.page == page) {
            self.stats.hits += 1;
            let hit = self.lru.remove(i);
            self.lru.push(hit);
        } else {
            self.stats.misses += 1;
            check_cancelled(control)?;
            let layout =
                Arc::new(snapshot.compose(std::slice::from_ref(plan), config, font.cloned()));
            let bytes = layout.memory_size();
            if self.budget != 0 && bytes > self.budget {
                return Err(Error::limit(
                    "A single editing page exceeds the page cache budget",
                ));
            }
            check_cancelled(control)?;
            self.lru.push(Entry {
                page,
                layout,
                bytes,
            });
            self.bytes += bytes;
            self.evict();
        }
        Ok(&self
            .lru
            .last()
            .expect("requested page fits the cache")
            .layout)
    }
}

impl EditPager {
    fn locked_cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Set LRU capacity (1 through 64). A zero byte budget disables the byte
    /// cap. This budget applies to materialized pages, excluding model runs.
    pub fn set_cache(&mut self, capacity: usize, byte_budget: usize) -> Result<()> {
        if !(1..=64).contains(&capacity) {
            return Err(Error::argument("Editing cache capacity must be in 1..=64"));
        }
        let cache = self
            .cache
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.capacity = capacity;
        cache.budget = byte_budget;
        cache.evict();
        Ok(())
    }

    /// Request count, hits and misses across revisions.
    pub fn cache_stats(&self) -> PagerCacheStats {
        self.locked_cache().stats
    }

    /// Share resident pages without modifying LRU order or hit counters.
    /// Edits rebase retained suffixes through copy-on-write.
    pub fn resident_pages(&self) -> Vec<(usize, Arc<Layout>)> {
        self.locked_cache()
            .lru
            .iter()
            .map(|e| (e.page, e.layout.clone()))
            .collect()
    }

    /// Number of retained single-page layouts.
    pub fn cached_count(&self) -> usize {
        self.locked_cache().lru.len()
    }

    /// Resident bytes of the page payloads using [Layout::memory_size].
    pub fn cached_bytes(&self) -> usize {
        self.locked_cache().bytes
    }

    /// Fetch an independently owned page from the cache.
    pub fn get(&self, page: usize) -> Result<Layout> {
        self.locked_cache()
            .get(
                page,
                &self.pages,
                &self.current,
                &self.config,
                self.font.as_ref(),
                None,
            )
            .cloned()
    }

    /// Borrow an LRU page without copying its glyphs. A hit needs no new
    /// layout work, so it remains accessible even after a cancelled edit.
    pub fn get_cached(&mut self, page: usize) -> Result<&Layout> {
        self.get_cached_with_control(page, None)
    }

    /// Borrow an LRU page, checking cancellation before publishing a miss.
    pub fn get_cached_with_control(
        &mut self,
        page: usize,
        control: Option<&Control<'_>>,
    ) -> Result<&Layout> {
        self.cache
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(
                page,
                &self.pages,
                &self.current,
                &self.config,
                self.font.as_ref(),
                control,
            )
    }
}
