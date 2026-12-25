// SPDX-License-Identifier: MIT

//! In-memory summaries that let a query skip posting blocks and read parts of them.
//!
//! Summaries are derived data. They use only the memory that the budget leaves
//! after the workspace, and are never persisted. A block without a summary is
//! simply read and searched.

use std::ops::Range;

use super::query::BlockHead;
use super::{BLOCK_BYTES, MAX_BLOCK_POSTS};
use crate::pager::content::is_combining_diacritic;

const FILTER_WORDS: usize = 64;
/// Postings per page. The first key of each page is kept in memory.
const PAGE_POSTS: usize = 256;
const PAGES: usize = MAX_BLOCK_POSTS / PAGE_POSTS;
/// Filters per allocation, so that growth never copies existing filters.
const CHUNK: usize = 32;
/// First scalar of the scripts whose pairs are distinctive. Before it, three
/// adjacent scalars form a feature.
const PAIR_SCRIPTS: u64 = 0x2e80;

/// First key of every page of a block, padded with the largest key.
#[derive(Clone, Copy)]
pub(super) struct PageKeys([u64; PAGES]);

impl PageKeys {
    pub(super) fn new() -> Self {
        Self([u64::MAX; PAGES])
    }

    /// Record the key of posting `index`. Oversized blocks are rejected before.
    pub(super) fn add(&mut self, index: usize, key: u64) {
        if index.is_multiple_of(PAGE_POSTS)
            && let Some(first) = self.0.get_mut(index / PAGE_POSTS)
        {
            *first = key;
        }
    }
}

/// Position, features and page keys of one posting block.
pub(super) struct Filter {
    pub(super) head: BlockHead,
    /// Scalars in the block, including marks.
    pub(super) scalars: usize,
    /// Whether the block contains combining marks.
    pub(super) marks: bool,
    pages: PageKeys,
    bits: [u64; FILTER_WORDS],
}

/// Features completed by the scalar `key`: one that starts at the scalar before
/// the previous one, and one that starts at the previous one.
pub(super) fn features(older: Option<u64>, old: Option<u64>, key: u64) -> [Option<u64>; 2] {
    let hash = |a: u64, b: u64, c: u64| {
        ((a << 42) | (b << 21) | c).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 52
    };
    let triple = older
        .zip(old)
        .filter(|(a, _)| *a < PAIR_SCRIPTS)
        .map(|(a, b)| hash(a, b, key));
    let pair = old
        .filter(|a| *a >= PAIR_SCRIPTS)
        .map(|a| hash(a, key, 0x1f_ffff));
    [triple, pair]
}

impl Filter {
    fn at(&self) -> u64 {
        self.head.posts_at - BLOCK_BYTES as u64
    }

    /// False if no scalar of this block starts `feature`.
    pub(super) fn may_contain(&self, feature: u64) -> bool {
        self.bits[(feature / 64) as usize] >> (feature % 64) & 1 != 0
    }

    /// Range of postings that includes all postings of `key`.
    pub(super) fn postings(&self, key: u64) -> Range<usize> {
        let pages = &self.pages.0[..self.head.count.div_ceil(PAGE_POSTS).min(PAGES)];
        let start = pages.partition_point(|&first| first < key);
        let end = pages.partition_point(|&first| first <= key);
        start.saturating_sub(1) * PAGE_POSTS..(end * PAGE_POSTS).min(self.head.count)
    }
}

/// Last two unmarked scalars of the part and the filters of their blocks.
#[derive(Default)]
pub(super) struct FeatureChain([Option<(u64, Option<usize>)>; 2]);

/// Filters in ascending block position.
#[derive(Default)]
pub(super) struct BlockFilters {
    chunks: Vec<Vec<Filter>>,
    open: Option<usize>,
}

impl BlockFilters {
    pub(super) fn memory_bytes(&self) -> usize {
        self.chunks.capacity() * size_of::<Vec<Filter>>()
            + self.chunks.len() * CHUNK * size_of::<Filter>()
    }

    fn len(&self) -> usize {
        self.chunks
            .last()
            .map_or(0, |last| (self.chunks.len() - 1) * CHUNK + last.len())
    }

    pub(super) fn get(&self, index: usize) -> Option<&Filter> {
        self.chunks.get(index / CHUNK)?.get(index % CHUNK)
    }

    /// Index of the filter for the block at file position `at`.
    pub(super) fn find(&self, at: u64) -> Option<usize> {
        let chunk = self
            .chunks
            .partition_point(|c| c.first().is_some_and(|f| f.at() <= at))
            .checked_sub(1)?;
        let slot = self.chunks[chunk]
            .binary_search_by_key(&at, Filter::at)
            .ok()?;
        Some(chunk * CHUNK + slot)
    }

    /// Make room for one more filter within `budget` bytes.
    fn reserve(&mut self, budget: usize) -> bool {
        if self.chunks.last().is_some_and(|c| c.len() < CHUNK) {
            return true;
        }
        let list = self.chunks.capacity();
        let grow = if self.chunks.len() == list { CHUNK } else { 0 };
        let mut need = self.memory_bytes() + CHUNK * size_of::<Filter>();
        if grow > 0 {
            // The old and new lists coexist while the list grows.
            need += (list + grow) * size_of::<Vec<Filter>>();
        }
        let mut chunk = Vec::new();
        if need > budget
            || self.chunks.try_reserve_exact(grow).is_err()
            || chunk.try_reserve_exact(CHUNK).is_err()
        {
            return false;
        }
        self.chunks.push(chunk);
        true
    }

    /// Start the block at file position `at`, with a filter if `budget` allows it.
    pub(super) fn begin(&mut self, at: u64, budget: usize) {
        self.open = None;
        if !self.reserve(budget) {
            return;
        }
        self.open = Some(self.len());
        let posts_at = at + BLOCK_BYTES as u64;
        if let Some(chunk) = self.chunks.last_mut() {
            chunk.push(Filter {
                head: BlockHead {
                    lo: 0,
                    hi: 0,
                    count: 0,
                    posts_at,
                    end: posts_at,
                },
                scalars: 0,
                marks: false,
                pages: PageKeys::new(),
                bits: [0; FILTER_WORDS],
            });
        }
    }

    fn get_mut(&mut self, index: Option<usize>) -> Option<&mut Filter> {
        let index = index?;
        self.chunks.get_mut(index / CHUNK)?.get_mut(index % CHUNK)
    }

    /// Add the next scalar of the part to the open block. A feature belongs to
    /// the block of its first scalar, which can be an earlier one.
    pub(super) fn add(&mut self, chain: &mut FeatureChain, ch: char, key: u64) {
        let open = self.open;
        let mark = is_combining_diacritic(ch);
        if let Some(filter) = self.get_mut(open) {
            filter.scalars += 1;
            filter.marks |= mark;
        }
        if mark {
            return;
        }
        let [older, old] = chain.0;
        let found = features(older.map(|s| s.0), old.map(|s| s.0), key);
        for (feature, scalar) in found.into_iter().zip([older, old]) {
            if let Some(feature) = feature
                && let Some(filter) = self.get_mut(scalar.and_then(|s| s.1))
            {
                filter.bits[(feature / 64) as usize] |= 1 << (feature % 64);
            }
        }
        chain.0 = [old, Some((key, open))];
    }

    /// Complete the open block.
    pub(super) fn finish(&mut self, head: BlockHead, pages: PageKeys) {
        let open = self.open.take();
        if let Some(filter) = self.get_mut(open) {
            filter.head = head;
            filter.pages = pages;
        }
    }

    /// Drop the filters of blocks at or after file position `at`.
    pub(super) fn truncate(&mut self, at: u64) {
        self.open = None;
        while let Some(last) = self.chunks.last_mut() {
            last.truncate(last.partition_point(|f| f.at() < at));
            if !last.is_empty() {
                break;
            }
            self.chunks.pop();
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(at: u64, count: usize) -> BlockHead {
        BlockHead {
            lo: 0,
            hi: at as usize,
            count,
            posts_at: at + 24,
            end: at + 24 + count as u64 * 16,
        }
    }

    #[test]
    fn filters_stay_in_budget_and_keep_block_order() {
        let budget = 100_000;
        let mut filters = BlockFilters::default();
        let mut chain = FeatureChain::default();
        for block in 0..400_u64 {
            filters.begin(block * 40, budget);
            filters.add(&mut chain, 'a', 1000 + block);
            filters.finish(head(block * 40, 1), PageKeys::new());
        }
        assert!(filters.memory_bytes() <= budget);
        let kept = filters.len() as u64;
        assert!((CHUNK as u64..400).contains(&kept));
        let mut false_hits = 0;
        for block in 0..kept {
            let filter = filters.get(filters.find(block * 40).unwrap()).unwrap();
            assert_eq!(filter.head.hi as u64, block * 40);
            // The feature ends two blocks later.
            let key = 1000 + block;
            let feature = features(Some(key), Some(key + 1), key + 2)[0].unwrap();
            assert!(filter.may_contain(feature));
            let other = features(Some(key + 1), Some(key), key + 2)[0].unwrap();
            false_hits += usize::from(filter.may_contain(other));
        }
        assert!(false_hits < 3);
        assert!(filters.find(5).is_none() && filters.find(kept * 40).is_none());

        filters.truncate(33 * 40);
        assert_eq!(filters.len(), 33);
        assert!(filters.find(32 * 40).is_some() && filters.find(33 * 40).is_none());
        filters.truncate(0);
        assert_eq!(filters.len(), 0);
        assert!(filters.find(0).is_none());
    }

    #[test]
    fn page_ranges_include_all_postings_of_a_key() {
        for keys in [
            (0..1000).map(|i| i / 7).collect::<Vec<u64>>(),
            (0..4096).map(|i| i / 900 * 10).collect(),
            vec![5; 700],
        ] {
            let mut filters = BlockFilters::default();
            let mut pages = PageKeys::new();
            for (i, &key) in keys.iter().enumerate() {
                pages.add(i, key);
            }
            filters.begin(0, 100_000);
            filters.finish(head(0, keys.len()), pages);
            let filter = filters.get(0).unwrap();
            for key in 0..200 {
                let range = filter.postings(key);
                let used = keys.iter().filter(|&&k| k == key).count();
                assert_eq!(keys[range].iter().filter(|&&k| k == key).count(), used);
            }
        }
    }
}
