use std::sync::{Arc, RwLockReadGuard};

use crate::error::Result;
use crate::storage::bplus_tree::bitset::BitSet;
use crate::storage::bplus_tree::dir::BPlusTreeDir;
use crate::storage::bplus_tree::leaf::{BPlusTreeLeaf, SearchLeafResult, SearchLeafWithParent};
use crate::storage::bplus_tree::record::Record;
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PAGE_SIZE, PageGuard, PageId};

/// Pre-decoded leaf cached in [`BptQueryCache`] for the duration of a single read query.
#[derive(Clone)]
struct CachedLeaf<const N: usize> {
    page_id: PageId,
    leaf: BPlusTreeLeaf<N>,
    base_record: Record<N>,
    last_record: Record<N>,
}

/// Small direct-mapped per-query cache of decoded B+Tree leaves and internal directory pages.
/// Eliminates repeated `BufferManager::get_page` mutex lookups and leaf header/redundant-byte
/// decoding when multiple Leapfrog tries repeatedly jump across hot leaves of the same B+Tree.
pub struct BptQueryCache<const N: usize> {
    dir_slots: Vec<Option<(PageId, PageGuard)>>,
    dir_mask: usize,
    dirty_dirs: Vec<u16>,
    leaf_slots: Vec<Option<CachedLeaf<N>>>,
    leaf_mask: usize,
    dirty_leaves: Vec<u16>,
    pending_dir_cap: usize,
    pending_leaf_cap: usize,
}

impl<const N: usize> std::fmt::Debug for BptQueryCache<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BptQueryCache")
            .field("dir_cap", &self.pending_dir_cap)
            .field("leaf_cap", &self.pending_leaf_cap)
            .finish()
    }
}

impl<const N: usize> BptQueryCache<N> {
    /// Creates an empty (disabled) cache with zero heap allocations.
    pub fn empty() -> Self {
        Self {
            dir_slots: Vec::new(),
            dir_mask: 0,
            dirty_dirs: Vec::new(),
            leaf_slots: Vec::new(),
            leaf_mask: 0,
            dirty_leaves: Vec::new(),
            pending_dir_cap: 0,
            pending_leaf_cap: 0,
        }
    }

    /// Initializes or clears the cache sized safely for `pool_pages` (keeping pinned slots <= 6.25%
    /// of the buffer pool, capped at 2048 leaves / 64 dirs). Backing tables are allocated lazily on
    /// first cross-leaf miss and cleared in O(touched) time so tiny queries pay zero overhead.
    pub fn reset_for_pool(&mut self, pool_pages: usize) {
        self.clear();
        let (dir_cap, leaf_cap) = if pool_pages >= 32_768 {
            (64, 2048)
        } else if pool_pages >= 16_384 {
            (64, 1024)
        } else if pool_pages >= 8_192 {
            (32, 512)
        } else if pool_pages >= 4_096 {
            (32, 256)
        } else if pool_pages >= 512 {
            (16, 64)
        } else {
            (0, 0)
        };
        if self.dir_slots.len() != dir_cap {
            self.dir_slots.clear();
            self.dir_mask = 0;
        }
        if self.leaf_slots.len() != leaf_cap {
            self.leaf_slots.clear();
            self.leaf_mask = 0;
        }
        self.pending_dir_cap = dir_cap;
        self.pending_leaf_cap = leaf_cap;
    }

    /// Clears all cached pinned pages in O(used) time (releasing buffer pool pins).
    pub fn clear(&mut self) {
        for idx in self.dirty_dirs.drain(..) {
            self.dir_slots[idx as usize] = None;
        }
        for idx in self.dirty_leaves.drain(..) {
            self.leaf_slots[idx as usize] = None;
        }
    }

    /// Searches directory `page_id` in cache without cloning its `PageGuard`, returning
    /// `(child_ptr, child_upper_bound)`.
    #[inline]
    pub(crate) fn search_dir(
        &mut self,
        buffer_manager: &Arc<BufferManager>,
        page_id: PageId,
        target: &Record<N>,
    ) -> Result<(i32, Option<Record<N>>)> {
        if self.pending_dir_cap > 0 {
            if self.dir_slots.is_empty() {
                self.dir_slots = vec![None; self.pending_dir_cap];
                self.dir_mask = self.pending_dir_cap - 1;
            }
            let idx = (page_id.page_number as usize) & self.dir_mask;
            let hit = self.dir_slots[idx]
                .as_ref()
                .is_some_and(|(pid, _)| *pid == page_id);
            if !hit {
                let guard = buffer_manager.get_page(page_id)?;
                if self.dir_slots[idx].is_none() {
                    self.dirty_dirs.push(idx as u16);
                }
                self.dir_slots[idx] = Some((page_id, guard));
            }
            let (_, guard) = self.dir_slots[idx].as_ref().unwrap();
            let data = guard.read();
            let key_count = BPlusTreeDir::<N>::node_key_count(&*data) as usize;
            let dir_index = BPlusTreeDir::<N>::search_child_index_in(&*data, target);
            let ptr = BPlusTreeDir::<N>::node_child(&*data, dir_index);
            let ub = if dir_index < key_count {
                Some(BPlusTreeDir::<N>::node_key(&*data, dir_index))
            } else {
                None
            };
            Ok((ptr, ub))
        } else {
            let guard = buffer_manager.get_page(page_id)?;
            let data = guard.read();
            let key_count = BPlusTreeDir::<N>::node_key_count(&*data) as usize;
            let dir_index = BPlusTreeDir::<N>::search_child_index_in(&*data, target);
            let ptr = BPlusTreeDir::<N>::node_child(&*data, dir_index);
            let ub = if dir_index < key_count {
                Some(BPlusTreeDir::<N>::node_key(&*data, dir_index))
            } else {
                None
            };
            Ok((ptr, ub))
        }
    }

    #[inline]
    pub(crate) fn get_or_load_dir(
        &mut self,
        buffer_manager: &Arc<BufferManager>,
        page_id: PageId,
    ) -> Result<PageGuard> {
        if self.pending_dir_cap > 0 {
            if self.dir_slots.is_empty() {
                self.dir_slots = vec![None; self.pending_dir_cap];
                self.dir_mask = self.pending_dir_cap - 1;
            }
            let idx = (page_id.page_number as usize) & self.dir_mask;
            if let Some((pid, guard)) = &self.dir_slots[idx]
                && *pid == page_id
            {
                return Ok(guard.clone());
            }
            let guard = buffer_manager.get_page(page_id)?;
            if self.dir_slots[idx].is_none() {
                self.dirty_dirs.push(idx as u16);
            }
            self.dir_slots[idx] = Some((page_id, guard.clone()));
            Ok(guard)
        } else {
            buffer_manager.get_page(page_id)
        }
    }

    /// Loads `page_id` from cache (or buffer manager) and searches for `target`, returning
    /// `Ok(None)` without cloning the cached `BPlusTreeLeaf` (`PageGuard`) when the found record
    /// exceeds `max`.
    #[inline]
    pub(crate) fn load_and_search_leaf_bounded(
        &mut self,
        buffer_manager: &Arc<BufferManager>,
        page_id: PageId,
        target: &Record<N>,
        max: &Record<N>,
    ) -> Result<Option<(BPlusTreeLeaf<N>, usize, Record<N>, Record<N>)>> {
        if self.pending_leaf_cap > 0 {
            if self.leaf_slots.is_empty() {
                self.leaf_slots = vec![None; self.pending_leaf_cap];
                self.leaf_mask = self.pending_leaf_cap - 1;
            }
            let idx = (page_id.page_number as usize) & self.leaf_mask;
            if let Some(entry) = &self.leaf_slots[idx]
                && entry.page_id == page_id
            {
                let (result_index, cur) = {
                    let data = entry.leaf.page.read();
                    entry.leaf.search_decoded(&*data, entry.base_record, target)
                };
                if result_index < entry.leaf.value_count as usize && cur > *max {
                    return Ok(None);
                }
                return Ok(Some((
                    entry.leaf.clone(),
                    result_index,
                    cur,
                    entry.last_record,
                )));
            }
            let child_page = buffer_manager.get_page(page_id)?;
            let (leaf, result_index, cur, base, last) =
                BPlusTreeLeaf::<N>::load_and_search_with_base(child_page, target);
            if self.leaf_slots[idx].is_none() {
                self.dirty_leaves.push(idx as u16);
            }
            if result_index < leaf.value_count as usize && cur > *max {
                self.leaf_slots[idx] = Some(CachedLeaf {
                    page_id,
                    leaf,
                    base_record: base,
                    last_record: last,
                });
                return Ok(None);
            }
            self.leaf_slots[idx] = Some(CachedLeaf {
                page_id,
                leaf: leaf.clone(),
                base_record: base,
                last_record: last,
            });
            Ok(Some((leaf, result_index, cur, last)))
        } else {
            let child_page = buffer_manager.get_page(page_id)?;
            let (leaf, result_index, cur, last) =
                BPlusTreeLeaf::<N>::load_and_search(child_page, target);
            if result_index < leaf.value_count as usize && cur > *max {
                return Ok(None);
            }
            Ok(Some((leaf, result_index, cur, last)))
        }
    }

    /// Loads `page_id` from cache (or buffer manager) and decodes slot 0 under a single read lock,
    /// returning `Ok(None)` without cloning the cached `BPlusTreeLeaf` if slot 0 exceeds `max`.
    #[inline]
    pub(crate) fn load_leaf_first_bounded(
        &mut self,
        buffer_manager: &Arc<BufferManager>,
        page_id: PageId,
        max: &Record<N>,
    ) -> Result<Option<(BPlusTreeLeaf<N>, Record<N>, Record<N>)>> {
        if self.pending_leaf_cap > 0 {
            if self.leaf_slots.is_empty() {
                self.leaf_slots = vec![None; self.pending_leaf_cap];
                self.leaf_mask = self.pending_leaf_cap - 1;
            }
            let idx = (page_id.page_number as usize) & self.leaf_mask;
            if let Some(entry) = &self.leaf_slots[idx]
                && entry.page_id == page_id
            {
                let mut first = entry.base_record;
                if entry.leaf.value_count > 0 {
                    let data = entry.leaf.page.read();
                    entry.leaf.update_record(&*data, 0, &mut first);
                    if first > *max {
                        return Ok(None);
                    }
                }
                return Ok(Some((entry.leaf.clone(), first, entry.last_record)));
            }
            let child_page = buffer_manager.get_page(page_id)?;
            let (leaf, first, base, last) = BPlusTreeLeaf::<N>::load_first_with_base(child_page);
            if self.leaf_slots[idx].is_none() {
                self.dirty_leaves.push(idx as u16);
            }
            if leaf.value_count > 0 && first > *max {
                self.leaf_slots[idx] = Some(CachedLeaf {
                    page_id,
                    leaf,
                    base_record: base,
                    last_record: last,
                });
                return Ok(None);
            }
            self.leaf_slots[idx] = Some(CachedLeaf {
                page_id,
                leaf: leaf.clone(),
                base_record: base,
                last_record: last,
            });
            Ok(Some((leaf, first, last)))
        } else {
            let child_page = buffer_manager.get_page(page_id)?;
            let (leaf, first, _base, last) = BPlusTreeLeaf::<N>::load_first_with_base(child_page);
            if leaf.value_count > 0 && first > *max {
                return Ok(None);
            }
            Ok(Some((leaf, first, last)))
        }
    }
}

/// Result of probing an arbitrary slot index inside a `BptIter`'s currently pinned leaf.
pub enum LeafSlotProbe<const N: usize> {
    /// Slot exists inside the current leaf and is `<= max`.
    Record(Record<N>),
    /// Slot exists inside the current leaf but exceeds `max` (range exhausted).
    ExceededMax,
    /// `pos >= leaf.value_count` and no `next_leaf` exists (tree exhausted).
    EndOfTree,
    /// `pos >= leaf.value_count` and `leaf.has_next()` is true (must cross to sibling leaf).
    NeedNextLeaf,
}

/// Iterator over a range of records in the B+Tree from `min` up to `max` (inclusive),
/// supporting both sequential `next()` and logarithmic `seek(target)` for Leapfrog Triejoin.
#[derive(Clone)]
pub struct BptIter<const N: usize> {
    buffer_manager: Arc<BufferManager>,
    root_page_id: PageId,
    /// Pinned root directory page (avoids `BufferManager::get_page(root)` on cross-leaf seeks).
    root_page: Option<PageGuard>,
    /// Direct parent directory page of `current_leaf`, valid for any forward target strictly
    /// less than `parent_upper_bound` (or unbounded when `None`).
    parent_dir: Option<PageGuard>,
    parent_upper_bound: Option<Record<N>>,
    current_leaf: Option<BPlusTreeLeaf<N>>,
    current_pos: usize,
    current_record: Record<N>,
    last_record: Record<N>,
    max: Record<N>,
}

impl<const N: usize> std::fmt::Debug for BptIter<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BptIter")
            .field("root_page_id", &self.root_page_id)
            .field("current_pos", &self.current_pos)
            .field("current_record", &self.current_record)
            .field("max", &self.max)
            .finish()
    }
}

impl<const N: usize> BptIter<N> {
    #[inline]
    fn load_leaf_bounds(leaf: &BPlusTreeLeaf<N>, data: &[u8]) -> (Record<N>, Record<N>) {
        let mut current_record = Record::zero();
        leaf.set_redundant_record(data, &mut current_record);
        let mut last_record = current_record;
        if leaf.value_count > 0 {
            leaf.update_record(data, (leaf.value_count as usize) - 1, &mut last_record);
        }
        (current_record, last_record)
    }

    pub fn new(
        buffer_manager: Arc<BufferManager>,
        root_page_id: PageId,
        search_result: SearchLeafResult<N>,
        max: Record<N>,
    ) -> Self {
        let (current_record, last_record) = {
            let data = search_result.leaf.page.read();
            Self::load_leaf_bounds(&search_result.leaf, &*data)
        };

        Self {
            buffer_manager,
            root_page_id,
            root_page: None,
            parent_dir: None,
            parent_upper_bound: None,
            current_leaf: Some(search_result.leaf),
            current_pos: search_result.result_index,
            current_record,
            last_record,
            max,
        }
    }

    pub fn new_with_parent(
        buffer_manager: Arc<BufferManager>,
        root_page: PageGuard,
        search_result: SearchLeafWithParent<N>,
        max: Record<N>,
    ) -> Self {
        let root_page_id = root_page.page_id();
        Self {
            buffer_manager,
            root_page_id,
            root_page: Some(root_page),
            parent_dir: Some(search_result.parent_dir),
            parent_upper_bound: search_result.parent_upper_bound,
            current_leaf: Some(search_result.leaf),
            current_pos: search_result.result_index,
            current_record: search_result.current_record,
            last_record: search_result.last_record,
            max,
        }
    }

    /// Returns the next record in `[current, max]` without advancing the iterator position.
    pub fn peek(&mut self) -> Result<Option<Record<N>>> {
        loop {
            let Some(leaf) = self.current_leaf.as_mut() else {
                return Ok(None);
            };

            if self.current_pos < leaf.value_count as usize {
                {
                    let data = leaf.page.read();
                    leaf.update_record(&*data, self.current_pos, &mut self.current_record);
                }

                if self.current_record <= self.max {
                    return Ok(Some(self.current_record));
                } else {
                    self.current_leaf = None;
                    return Ok(None);
                }
            } else if leaf.has_next() {
                if let Err(e) = leaf.update_to_next_leaf(&self.buffer_manager) {
                    self.current_leaf = None;
                    return Err(e);
                }
                self.current_pos = 0;
                let data = leaf.page.read();
                let (cur, last) = Self::load_leaf_bounds(leaf, &*data);
                self.current_record = cur;
                self.last_record = last;
                if let Some(ub) = self.parent_upper_bound
                    && self.last_record >= ub
                {
                    self.parent_dir = None;
                }
            } else {
                self.current_leaf = None;
                return Ok(None);
            }
        }
    }

    /// Advances the iterator by one record and returns the new current record (if `<= max`).
    #[inline]
    pub fn advance_and_peek(&mut self) -> Result<Option<Record<N>>> {
        self.current_pos += 1;
        self.peek()
    }

    /// Cache-backed version of [`Self::peek`] that fetches sibling leaves through `cache`
    /// (zero buffer-pool lookups & zero header decodes on cache hit).
    pub fn peek_cached(&mut self, cache: &mut BptQueryCache<N>) -> Result<Option<Record<N>>> {
        loop {
            let Some(leaf) = self.current_leaf.as_ref() else {
                return Ok(None);
            };

            if self.current_pos < leaf.value_count as usize {
                {
                    let data = leaf.page.read();
                    leaf.update_record(&*data, self.current_pos, &mut self.current_record);
                }

                if self.current_record <= self.max {
                    return Ok(Some(self.current_record));
                } else {
                    self.current_leaf = None;
                    return Ok(None);
                }
            } else if leaf.has_next() {
                let next_page_id = PageId::new(self.root_page_id.graph_id, leaf.next_leaf());
                let Some((next_leaf, first, last)) =
                    cache.load_leaf_first_bounded(&self.buffer_manager, next_page_id, &self.max)?
                else {
                    self.current_leaf = None;
                    return Ok(None);
                };
                let vc = next_leaf.value_count;
                self.current_leaf = Some(next_leaf);
                self.current_pos = 0;
                self.current_record = first;
                self.last_record = last;
                if let Some(ub) = self.parent_upper_bound
                    && self.last_record >= ub
                {
                    self.parent_dir = None;
                }
                if vc > 0 {
                    return Ok(Some(self.current_record));
                }
            } else {
                self.current_leaf = None;
                return Ok(None);
            }
        }
    }

    /// Cache-backed version of [`Self::advance_and_peek`].
    #[inline]
    pub fn advance_and_peek_cached(
        &mut self,
        cache: &mut BptQueryCache<N>,
    ) -> Result<Option<Record<N>>> {
        self.current_pos += 1;
        self.peek_cached(cache)
    }

    /// Clones this iterator at the exact same leaf and slot with a tighter upper bound `max`.
    /// Omits `root_page` and `parent_dir` clones so descending into `level > 0` avoids
    /// 8 extra atomic `Arc`/`pins` RMWs (they are populated lazily only if a child crosses a leaf).
    #[inline]
    pub fn clone_with_max(&self, max: Record<N>) -> Self {
        Self {
            buffer_manager: self.buffer_manager.clone(),
            root_page_id: self.root_page_id,
            root_page: None,
            parent_dir: None,
            parent_upper_bound: None,
            current_leaf: self.current_leaf.clone(),
            current_pos: self.current_pos,
            current_record: self.current_record,
            last_record: self.last_record,
            max,
        }
    }

    /// Lightweight clone for a follower cursor that only borrows `current_leaf` as a pinned
    /// parent (omits `root_page` and `parent_dir` clones).
    #[inline]
    pub fn clone_position(&self) -> Self {
        self.clone_with_max(self.max)
    }

    /// Updates this follower cursor in-place from `src`, skipping `buffer_manager`, `root_page`,
    /// `parent_dir`, and same-page `current_leaf` atomic clones (zero atomics when on the same leaf).
    #[inline]
    pub fn copy_position_from(&mut self, src: &Self) {
        self.root_page_id = src.root_page_id;
        self.current_pos = src.current_pos;
        self.current_record = src.current_record;
        self.last_record = src.last_record;
        self.max = src.max;
        match (&self.current_leaf, &src.current_leaf) {
            (Some(dst_leaf), Some(src_leaf)) if dst_leaf.page_id() == src_leaf.page_id() => {}
            _ => {
                self.current_leaf = src.current_leaf.clone();
            }
        }
    }

    /// Resets this level-0 cursor in-place from a cached initial `src` cursor, skipping
    /// `buffer_manager`, `root_page`, and unchanged `parent_dir` / `current_leaf` atomic clones.
    #[inline]
    pub fn reset_from(&mut self, src: &Self) {
        self.root_page_id = src.root_page_id;
        self.parent_upper_bound = src.parent_upper_bound;
        self.current_pos = src.current_pos;
        self.current_record = src.current_record;
        self.last_record = src.last_record;
        self.max = src.max;
        match (&self.parent_dir, &src.parent_dir) {
            (Some(d), Some(s)) if d.page_id() == s.page_id() => {}
            (None, None) => {}
            _ => {
                self.parent_dir = src.parent_dir.clone();
            }
        }
        match (&self.current_leaf, &src.current_leaf) {
            (Some(d), Some(s)) if d.page_id() == s.page_id() => {}
            (None, None) => {}
            _ => {
                self.current_leaf = src.current_leaf.clone();
            }
        }
    }

    /// Clones this cursor omitting `root_page` (cached seeks look up `root_page_id` directly in `BptQueryCache`).
    #[inline]
    pub fn clone_without_root(&self) -> Self {
        Self {
            buffer_manager: self.buffer_manager.clone(),
            root_page_id: self.root_page_id,
            root_page: None,
            parent_dir: self.parent_dir.clone(),
            parent_upper_bound: self.parent_upper_bound,
            current_leaf: self.current_leaf.clone(),
            current_pos: self.current_pos,
            current_record: self.current_record,
            last_record: self.last_record,
            max: self.max,
        }
    }

    /// Clones this iterator positioned at `pos` with upper bound `max` (used when an inline
    /// leaf enumeration crosses a leaf boundary).
    #[inline]
    pub fn clone_at_pos_with_max(&self, pos: usize, max: Record<N>) -> Self {
        Self {
            buffer_manager: self.buffer_manager.clone(),
            root_page_id: self.root_page_id,
            root_page: None,
            parent_dir: None,
            parent_upper_bound: None,
            current_leaf: self.current_leaf.clone(),
            current_pos: pos,
            current_record: self.current_record,
            last_record: self.last_record,
            max,
        }
    }

    /// Returns the cached current record (valid immediately after `peek()`, `seek_and_peek()`,
    /// or `advance_and_peek()` returned `Ok(Some(_))`).
    #[inline]
    pub fn current_record(&self) -> Record<N> {
        self.current_record
    }

    /// Returns the current slot index inside the pinned leaf.
    #[inline]
    pub fn current_pos(&self) -> usize {
        self.current_pos
    }

    /// Returns true if `target` can be sought directly inside this iterator's currently pinned leaf.
    #[inline]
    pub fn can_seek_in_leaf(&self, target: &Record<N>) -> bool {
        self.current_leaf
            .as_ref()
            .is_some_and(|leaf| leaf.value_count > 0 && *target <= self.last_record)
    }

    /// Performs a forward galloping seek starting at `pos` inside this iterator's currently pinned
    /// leaf without mutating `self` or cloning `PageGuard`.
    /// Caller must ensure `can_seek_in_leaf(target)` is true and `cur_buf` holds this leaf's
    /// redundant bytes.
    #[inline]
    pub fn seek_in_pinned_leaf(
        &self,
        pos: usize,
        target: &Record<N>,
        cur_buf: &mut Record<N>,
    ) -> Option<usize> {
        let leaf = self.current_leaf.as_ref()?;
        let idx = {
            let data = leaf.page.read();
            leaf.search_index_from_buf(&*data, pos, target, cur_buf)
        };
        if idx < leaf.value_count as usize {
            Some(idx)
        } else {
            None
        }
    }

    /// Fast prefix-only probe for slot `pos` on the currently pinned leaf (used by `next_enum`).
    /// Since `pos - 1` on the same leaf already matched `prefix[0..prefix_len]`, every redundant
    /// byte `< prefix_len` automatically matches; we only compare unique bytes `< prefix_len` and
    /// immediately return `ExceededMax` on the first mismatch without decoding trailing columns.
    #[inline]
    pub fn probe_prefix_in_leaf(
        &self,
        pos: usize,
        prefix: &[u8; N],
        prefix_len: usize,
        need_record: bool,
    ) -> LeafSlotProbe<N> {
        let Some(leaf) = self.current_leaf.as_ref() else {
            return LeafSlotProbe::EndOfTree;
        };
        if pos < leaf.value_count as usize {
            let unique_size = N - leaf.redundant_count;
            let rec_start = 8 + BitSet::<N>::BYTES + leaf.redundant_count + pos * unique_size;
            let data = leaf.page.read();
            let src = &data[rec_start..rec_start + unique_size];
            for (uniq_idx, &bp) in leaf.unique_positions[..unique_size].iter().enumerate() {
                let bp = bp as usize;
                if bp >= prefix_len {
                    break;
                }
                if src[uniq_idx] != prefix[bp] {
                    return LeafSlotProbe::ExceededMax;
                }
            }
            if !need_record {
                return LeafSlotProbe::Record(Record::zero());
            }
            let mut rec = self.current_record;
            for (uniq_idx, &bp) in leaf.unique_positions[..unique_size].iter().enumerate() {
                rec[bp as usize] = src[uniq_idx];
            }
            LeafSlotProbe::Record(rec)
        } else if leaf.has_next() {
            LeafSlotProbe::NeedNextLeaf
        } else {
            LeafSlotProbe::EndOfTree
        }
    }

    /// Probes slot `pos` on the currently pinned leaf without cloning `PageGuard` or mutating
    /// this iterator's position (used for zero-clone inline enumeration of trailing columns).
    #[inline]
    pub fn probe_in_leaf(&self, pos: usize, max: &Record<N>) -> LeafSlotProbe<N> {
        let Some(leaf) = self.current_leaf.as_ref() else {
            return LeafSlotProbe::EndOfTree;
        };
        if pos < leaf.value_count as usize {
            let mut rec = self.current_record;
            {
                let data = leaf.page.read();
                leaf.update_record(&*data, pos, &mut rec);
            }
            if rec <= *max {
                LeafSlotProbe::Record(rec)
            } else {
                LeafSlotProbe::ExceededMax
            }
        } else if leaf.has_next() {
            LeafSlotProbe::NeedNextLeaf
        } else {
            LeafSlotProbe::EndOfTree
        }
    }

    /// Same as [`Self::seek_and_peek`], consulting `cache` for cross-leaf directory and decoded leaf hits.
    pub fn seek_and_peek_cached(
        &mut self,
        target: &Record<N>,
        cache: &mut BptQueryCache<N>,
    ) -> Result<Option<Record<N>>> {
        if *target > self.max || self.current_leaf.is_none() {
            self.current_leaf = None;
            return Ok(None);
        }

        // Fast path 1: target falls within the currently pinned leaf (zero buffer-pool lookups)
        if let Some(leaf) = self.current_leaf.as_ref()
            && leaf.value_count > 0
            && *target <= self.last_record
        {
            let idx = {
                let data = leaf.page.read();
                leaf.search_index_from_buf(
                    &*data,
                    self.current_pos,
                    target,
                    &mut self.current_record,
                )
            };
            self.current_pos = idx;
            if idx < leaf.value_count as usize {
                if self.current_record <= self.max {
                    return Ok(Some(self.current_record));
                } else {
                    self.current_leaf = None;
                    return Ok(None);
                }
            }
            return self.peek_cached(cache);
        }

        // Fast path 2: target still lies inside the cached parent directory's subtree ->
        // binary-search `parent_dir` directly and look up the leaf in `BptQueryCache`!
        if let Some(pdir) = self.parent_dir.as_ref()
            && self.parent_upper_bound.is_none_or(|ub| *target < ub)
        {
            let child_ptr = {
                let data = pdir.read();
                let dir_idx = BPlusTreeDir::<N>::search_child_index_in(&*data, target);
                BPlusTreeDir::<N>::node_child(&*data, dir_idx)
            };
            debug_assert!(child_ptr >= 0, "parent_dir must point directly to leaves");
            let child_page_id = PageId::new(self.root_page_id.graph_id, child_ptr as u32);
            let Some((leaf, result_index, cur, last)) = cache.load_and_search_leaf_bounded(
                &self.buffer_manager,
                child_page_id,
                target,
                &self.max,
            )?
            else {
                self.current_leaf = None;
                return Ok(None);
            };
            let vc = leaf.value_count as usize;
            self.current_leaf = Some(leaf);
            self.current_pos = result_index;
            self.current_record = cur;
            self.last_record = last;

            if result_index < vc {
                return Ok(Some(self.current_record));
            }
            return self.peek_cached(cache);
        }

        // Fallback: descend from root directory via `BptQueryCache` (zero `get_page(root)` on upgraded cursors)
        let cur_parent_id = self.parent_dir.as_ref().map(|p| p.page_id());
        let Some((leaf, result_index, cur, last, new_parent, new_ub)) =
            BPlusTreeDir::<N>::search_leaf_with_parent_cached_ref(
                self.root_page.as_ref(),
                self.root_page_id,
                &self.buffer_manager,
                target,
                &self.max,
                cur_parent_id,
                cache,
            )?
        else {
            self.current_leaf = None;
            return Ok(None);
        };
        let vc = leaf.value_count as usize;

        if let Some(p) = new_parent {
            self.parent_dir = Some(p);
        }
        self.parent_upper_bound = new_ub;
        self.current_leaf = Some(leaf);
        self.current_pos = result_index;
        self.current_record = cur;
        self.last_record = last;

        if result_index < vc {
            return Ok(Some(self.current_record));
        }
        self.peek_cached(cache)
    }

    /// Advances the iterator forward to the first record `>= target` (bounded by `max`)
    /// and returns it in minimal page reads:
    /// 1. Same pinned leaf: 0 buffer-pool lookups, 1 `RwLock::read` (zero-waste galloping search).
    /// 2. Same parent directory: 1 buffer-pool lookup (exact target leaf), 1 leaf `RwLock::read`.
    /// 3. Cross-directory jump: descends from pinned `root_page` (0 root lookup) and refreshes `parent_dir`.
    pub fn seek_and_peek(&mut self, target: &Record<N>) -> Result<Option<Record<N>>> {
        if *target > self.max || self.current_leaf.is_none() {
            self.current_leaf = None;
            return Ok(None);
        }

        // Fast path 1: target falls within the currently pinned leaf (zero buffer-pool lookups)
        if let Some(leaf) = self.current_leaf.as_ref()
            && leaf.value_count > 0
            && *target <= self.last_record
        {
            let idx = {
                let data = leaf.page.read();
                leaf.search_index_from_buf(
                    &*data,
                    self.current_pos,
                    target,
                    &mut self.current_record,
                )
            };
            self.current_pos = idx;
            if idx < leaf.value_count as usize {
                if self.current_record <= self.max {
                    return Ok(Some(self.current_record));
                } else {
                    self.current_leaf = None;
                    return Ok(None);
                }
            }
            return self.peek();
        }

        // Fast path 2: target still lies inside the cached parent directory's subtree ->
        // binary-search `parent_dir` directly and fetch ONLY the exact target leaf (1 `get_page`!).
        if let Some(pdir) = self.parent_dir.as_ref()
            && self.parent_upper_bound.is_none_or(|ub| *target < ub)
        {
            let child_ptr = {
                let data = pdir.read();
                let dir_idx = BPlusTreeDir::<N>::search_child_index_in(&*data, target);
                BPlusTreeDir::<N>::node_child(&*data, dir_idx)
            };
            debug_assert!(child_ptr >= 0, "parent_dir must point directly to leaves");
            let child_page = self
                .buffer_manager
                .get_page(PageId::new(self.root_page_id.graph_id, child_ptr as u32))?;
            let (leaf, result_index, cur, last) =
                BPlusTreeLeaf::<N>::load_and_search(child_page, target);
            let vc = leaf.value_count as usize;
            self.current_leaf = Some(leaf);
            self.current_pos = result_index;
            self.current_record = cur;
            self.last_record = last;

            if result_index < vc {
                if self.current_record <= self.max {
                    return Ok(Some(self.current_record));
                } else {
                    self.current_leaf = None;
                    return Ok(None);
                }
            }
            return self.peek();
        }

        // Fallback: descend from pinned root directory without cloning `root_page`
        if self.root_page.is_none() {
            let rp = self.buffer_manager.get_page(self.root_page_id)?;
            self.root_page = Some(rp);
        }
        let rp = self.root_page.as_ref().unwrap();
        let search_res =
            BPlusTreeDir::<N>::search_leaf_with_parent_ref(rp, &self.buffer_manager, target)?;
        let vc = search_res.leaf.value_count as usize;

        self.parent_dir = Some(search_res.parent_dir);
        self.parent_upper_bound = search_res.parent_upper_bound;
        self.current_leaf = Some(search_res.leaf);
        self.current_pos = search_res.result_index;
        self.current_record = search_res.current_record;
        self.last_record = search_res.last_record;

        if search_res.result_index < vc {
            if self.current_record <= self.max {
                return Ok(Some(self.current_record));
            } else {
                self.current_leaf = None;
                return Ok(None);
            }
        }
        self.peek()
    }

    /// Advances the iterator forward to the first record `>= target` (bounded by `max`).
    pub fn seek(&mut self, target: &Record<N>) -> Result<()> {
        let _ = self.seek_and_peek(target)?;
        Ok(())
    }

    /// Returns true if `target` falls within the remaining slots of the currently pinned leaf.
    #[inline]
    pub fn can_seek_in_current_leaf(&self, target: &Record<N>) -> bool {
        self.current_leaf.as_ref().is_some_and(|leaf| {
            self.current_pos < leaf.value_count as usize && *target <= self.last_record
        })
    }

    /// Ensures the iterator is positioned on a leaf with remaining slots (advancing across
    /// finished/empty leaves via `next_leaf` if needed), acquires ONE `RwLock::read()` guard on
    /// that leaf, and invokes `f` with a [`PinnedLeafScanner`].
    ///
    /// Returns `Ok(Some(out))` if a leaf was scanned, or `Ok(None)` if the iterator is exhausted.
    pub fn scan_pinned_leaf<R>(
        &mut self,
        f: impl FnOnce(&mut PinnedLeafScanner<'_, N>) -> R,
    ) -> Result<Option<R>> {
        loop {
            let Some(leaf) = self.current_leaf.as_ref() else {
                return Ok(None);
            };
            if self.current_pos < leaf.value_count as usize {
                break;
            }
            if leaf.has_next() {
                let next_page_id = PageId::new(self.root_page_id.graph_id, leaf.next_leaf());
                let next_page = match self.buffer_manager.get_page(next_page_id) {
                    Ok(p) => p,
                    Err(e) => {
                        self.current_leaf = None;
                        return Err(e);
                    }
                };
                let (next_leaf, first, _base, last) =
                    BPlusTreeLeaf::<N>::load_first_with_base(next_page);
                let vc = next_leaf.value_count;
                if vc > 0 && first > self.max {
                    self.current_leaf = None;
                    return Ok(None);
                }
                self.current_leaf = Some(next_leaf);
                self.current_pos = 0;
                self.current_record = first;
                self.last_record = last;
                if let Some(ub) = self.parent_upper_bound
                    && self.last_record >= ub
                {
                    self.parent_dir = None;
                }
            } else {
                self.current_leaf = None;
                return Ok(None);
            }
        }

        let (res, exceeded_max) = {
            let leaf = self.current_leaf.as_ref().unwrap();
            let data = leaf.page.read();
            let unique_size = N - leaf.redundant_count;
            let records_offset = 8 + BitSet::<N>::BYTES + leaf.redundant_count;
            let mut scanner = PinnedLeafScanner {
                leaf,
                data,
                pos: &mut self.current_pos,
                current_record: &mut self.current_record,
                last_record: self.last_record,
                max: self.max,
                unique_size,
                records_offset,
                exceeded_max: false,
            };
            let out = f(&mut scanner);
            (out, scanner.exceeded_max)
        };

        if exceeded_max {
            self.current_leaf = None;
        }
        Ok(Some(res))
    }
}

/// Borrowed, lock-held scanner over a single pinned B+Tree leaf page.
///
/// Created by [`BptIter::scan_pinned_leaf`]; holds one `RwLockReadGuard` for the entire closure
/// so callers can seek across multiple sorted keys and decode consecutive records on the leaf
/// without per-record `RwLock` lock/unlock pairs or `Record<N>` value copies.
pub struct PinnedLeafScanner<'a, const N: usize> {
    leaf: &'a BPlusTreeLeaf<N>,
    data: RwLockReadGuard<'a, [u8; PAGE_SIZE]>,
    pos: &'a mut usize,
    current_record: &'a mut Record<N>,
    last_record: Record<N>,
    max: Record<N>,
    unique_size: usize,
    records_offset: usize,
    exceeded_max: bool,
}

impl<'a, const N: usize> PinnedLeafScanner<'a, N> {
    /// Returns the last record stored on this leaf page.
    #[inline]
    pub fn last_record(&self) -> &Record<N> {
        &self.last_record
    }

    /// Returns whether scanning stopped because a record exceeded the iterator's `max` bound.
    #[inline]
    pub fn exceeded_max(&self) -> bool {
        self.exceeded_max
    }

    /// Returns the currently decoded record buffer (valid immediately after `peek_record()` or
    /// `seek_in_leaf()` returned `Some`).
    #[inline]
    pub fn current_record(&self) -> &Record<N> {
        self.current_record
    }

    /// Advances the slot position by 1 without decoding.
    #[inline]
    pub fn advance(&mut self) {
        *self.pos += 1;
    }

    /// Decodes the record at the current slot into `current_record` and returns a reference to it
    /// if within the leaf and `<= max`. Does not advance the slot position.
    #[inline]
    pub fn peek_record(&mut self) -> Option<&Record<N>> {
        if self.exceeded_max || *self.pos >= self.leaf.value_count as usize {
            return None;
        }
        let rec_start = self.records_offset + (*self.pos) * self.unique_size;
        let src = &self.data[rec_start..rec_start + self.unique_size];
        for (u, &bp) in self.leaf.unique_positions[..self.unique_size]
            .iter()
            .enumerate()
        {
            self.current_record[bp as usize] = src[u];
        }
        if *self.current_record <= self.max {
            Some(&*self.current_record)
        } else {
            self.exceeded_max = true;
            None
        }
    }

    /// Galloping-seeks forward inside this leaf to the first record `>= target`, decoding it into
    /// `current_record` and returning a reference if `<= max`. Leaves slot position pointing AT
    /// that record.
    #[inline]
    pub fn seek_in_leaf(&mut self, target: &Record<N>) -> Option<&Record<N>> {
        if self.exceeded_max
            || *self.pos >= self.leaf.value_count as usize
            || *target > self.last_record
        {
            return None;
        }
        let idx =
            self.leaf
                .search_index_from_buf(&*self.data, *self.pos, target, self.current_record);
        *self.pos = idx;
        if idx < self.leaf.value_count as usize {
            if *self.current_record <= self.max {
                Some(&*self.current_record)
            } else {
                self.exceeded_max = true;
                None
            }
        } else {
            None
        }
    }
}

impl<const N: usize> Iterator for BptIter<N> {
    type Item = Result<Record<N>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.peek() {
            Ok(Some(rec)) => {
                self.current_pos += 1;
                Some(Ok(rec))
            }
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }
}

/// Reverse B+Tree range iterator over `[min, max]` inclusive (descending order).
///
/// Uses a lightweight directory path stack (`dir_stack`, depth 1–4) to walk leaves in reverse
/// without requiring any on-disk `prev_leaf` pointer or format changes.
pub struct BptRevIter<const N: usize> {
    buffer_manager: Arc<BufferManager>,
    graph_id: u32,
    dir_stack: Vec<(PageGuard, usize)>,
    current_leaf: Option<BPlusTreeLeaf<N>>,
    current_pos: isize,
    current_record: Record<N>,
    min: Record<N>,
}

impl<const N: usize> std::fmt::Debug for BptRevIter<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BptRevIter")
            .field("graph_id", &self.graph_id)
            .field("depth", &self.dir_stack.len())
            .field("current_pos", &self.current_pos)
            .field("min", &self.min)
            .finish()
    }
}

impl<const N: usize> BptRevIter<N> {
    /// Initializes a reverse iterator positioned at the largest record `<= max` (bounded below by `min`).
    pub fn new(
        buffer_manager: Arc<BufferManager>,
        root_page: PageGuard,
        min: Record<N>,
        max: &Record<N>,
    ) -> Result<Self> {
        let graph_id = root_page.graph_id();
        if min > *max {
            return Ok(Self {
                buffer_manager,
                graph_id,
                dir_stack: Vec::new(),
                current_leaf: None,
                current_pos: -1,
                current_record: Record::zero(),
                min,
            });
        }

        let mut dir_stack: Vec<(PageGuard, usize)> = Vec::with_capacity(4);
        let mut cur_dir = root_page;

        let leaf_page = loop {
            let (child_idx, child_ptr) = {
                let data = cur_dir.read();
                let idx = BPlusTreeDir::<N>::search_child_index_in(&*data, max);
                let ptr = BPlusTreeDir::<N>::node_child(&*data, idx);
                (idx, ptr)
            };
            dir_stack.push((cur_dir, child_idx));

            if child_ptr >= 0 {
                break buffer_manager.get_page(PageId::new(graph_id, child_ptr as u32))?;
            }
            cur_dir = buffer_manager.get_page(PageId::new(graph_id, (-child_ptr) as u32))?;
        };

        let leaf = BPlusTreeLeaf::<N>::new(leaf_page);
        let mut current_record = Record::zero();
        let current_pos = {
            let data = leaf.page.read();
            leaf.set_redundant_record(&*data, &mut current_record);
            let idx = leaf.search_index(&*data, max);
            if idx < leaf.value_count as usize && leaf.equal_record(&*data, max, idx) {
                idx as isize
            } else {
                (idx as isize) - 1
            }
        };

        Ok(Self {
            buffer_manager,
            graph_id,
            dir_stack,
            current_leaf: Some(leaf),
            current_pos,
            current_record,
            min,
        })
    }

    /// Moves `current_leaf` to the immediately preceding leaf via `dir_stack`.
    /// Returns `Ok(true)` if a previous leaf exists, `Ok(false)` at the beginning of the tree.
    fn move_to_prev_leaf(&mut self) -> Result<bool> {
        while let Some((dir_page, child_idx)) = self.dir_stack.pop() {
            if child_idx == 0 {
                continue;
            }
            let prev_idx = child_idx - 1;
            let mut ptr = {
                let data = dir_page.read();
                BPlusTreeDir::<N>::node_child(&*data, prev_idx)
            };
            self.dir_stack.push((dir_page, prev_idx));

            // Descend along rightmost child pointers down to the previous leaf
            while ptr < 0 {
                let child_dir = self
                    .buffer_manager
                    .get_page(PageId::new(self.graph_id, (-ptr) as u32))?;
                let (right_idx, right_ptr) = {
                    let data = child_dir.read();
                    let kc = BPlusTreeDir::<N>::node_key_count(&*data) as usize;
                    let p = BPlusTreeDir::<N>::node_child(&*data, kc);
                    (kc, p)
                };
                self.dir_stack.push((child_dir, right_idx));
                ptr = right_ptr;
            }

            let leaf_page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, ptr as u32))?;
            let leaf = BPlusTreeLeaf::<N>::new(leaf_page);
            let pos = {
                let data = leaf.page.read();
                leaf.set_redundant_record(&*data, &mut self.current_record);
                (leaf.value_count as isize) - 1
            };
            self.current_leaf = Some(leaf);
            self.current_pos = pos;
            return Ok(true);
        }

        self.current_leaf = None;
        self.current_pos = -1;
        Ok(false)
    }

    /// Returns the next record in descending order within `[min, max]`, or `Ok(None)` when exhausted.
    pub fn next_record(&mut self) -> Result<Option<Record<N>>> {
        loop {
            let Some(leaf) = self.current_leaf.as_ref() else {
                return Ok(None);
            };

            if self.current_pos >= 0 {
                {
                    let data = leaf.page.read();
                    leaf.update_record(&*data, self.current_pos as usize, &mut self.current_record);
                }
                if self.current_record >= self.min {
                    self.current_pos -= 1;
                    return Ok(Some(self.current_record));
                } else {
                    self.current_leaf = None;
                    self.current_pos = -1;
                    return Ok(None);
                }
            }

            if !self.move_to_prev_leaf()? {
                return Ok(None);
            }
        }
    }
}

impl<const N: usize> Iterator for BptRevIter<N> {
    type Item = Result<Record<N>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.next_record() {
            Ok(Some(rec)) => Some(Ok(rec)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }
}
