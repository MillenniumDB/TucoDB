use std::sync::Arc;

use crate::error::Result;
use crate::storage::bplus_tree::dir::BPlusTreeDir;
use crate::storage::bplus_tree::leaf::{BPlusTreeLeaf, SearchLeafResult};
use crate::storage::bplus_tree::record::Record;
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::PageId;

/// Iterator over a range of records in the B+Tree from `min` up to `max` (inclusive),
/// supporting sequential `next()`, galloping / adjacent-leaf `seek(target)`, and leaf-reusing
/// `reposition(min, max)` for Leapfrog Triejoin.
pub struct BptIter<const N: usize> {
    buffer_manager: Arc<BufferManager>,
    root_page_id: PageId,
    current_leaf: Option<BPlusTreeLeaf<N>>,
    current_pos: usize,
    current_record: Record<N>,
    max: Record<N>,
    exhausted: bool,
}

impl<const N: usize> std::fmt::Debug for BptIter<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BptIter")
            .field("root_page_id", &self.root_page_id)
            .field("current_pos", &self.current_pos)
            .field("current_record", &self.current_record)
            .field("max", &self.max)
            .field("exhausted", &self.exhausted)
            .finish()
    }
}

impl<const N: usize> BptIter<N> {
    pub fn new(
        buffer_manager: Arc<BufferManager>,
        root_page_id: PageId,
        search_result: SearchLeafResult<N>,
        max: Record<N>,
    ) -> Self {
        let mut current_record = Record::zero();
        {
            let data = search_result.leaf.page.read();
            search_result
                .leaf
                .set_redundant_record(&*data, &mut current_record);
        }

        Self {
            buffer_manager,
            root_page_id,
            current_leaf: Some(search_result.leaf),
            current_pos: search_result.result_index,
            current_record,
            max,
            exhausted: false,
        }
    }

    /// Marks this iterator as exhausted for the current `[min, max]` range while retaining
    /// the pinned leaf so a subsequent [`BptIter::reposition`] can reuse it without a root descent.
    #[inline]
    pub fn exhaust(&mut self) {
        self.exhausted = true;
    }

    fn descend_from_root(&mut self, target: &Record<N>) -> Result<()> {
        let root_page = self.buffer_manager.get_page(self.root_page_id)?;
        let root_dir = BPlusTreeDir::<N>::new(root_page);
        let search_res = root_dir.search_leaf(&self.buffer_manager, target)?;

        let mut rec = Record::zero();
        {
            let data = search_res.leaf.page.read();
            search_res.leaf.set_redundant_record(&*data, &mut rec);
        }

        self.current_leaf = Some(search_res.leaf);
        self.current_pos = search_res.result_index;
        self.current_record = rec;
        Ok(())
    }

    /// Repositions this iterator to a new `[min, max]` range while reusing the currently pinned
    /// leaf (or its immediate sibling leaf) whenever `min` falls at or after the leaf's first key.
    ///
    /// Falls back to an `O(log_B N)` root descent only when backtracking to an earlier leaf or
    /// skipping across multiple leaves.
    pub fn reposition(&mut self, min: &Record<N>, max: Record<N>) -> Result<()> {
        self.max = max;
        if *min > self.max {
            self.exhausted = true;
            return Ok(());
        }
        self.exhausted = false;

        if let Some(leaf) = self.current_leaf.as_ref()
            && leaf.value_count > 0
        {
            let n = leaf.value_count as usize;
            let data = leaf.page.read();
            let mut first_rec = self.current_record;
            leaf.update_record(&*data, 0, &mut first_rec);
            if *min >= first_rec {
                let mut last_rec = self.current_record;
                leaf.update_record(&*data, n - 1, &mut last_rec);
                if *min <= last_rec {
                    let start_pos = if self.current_pos < n {
                        let mut cur_rec = self.current_record;
                        leaf.update_record(&*data, self.current_pos, &mut cur_rec);
                        if *min >= cur_rec {
                            self.current_pos
                        } else {
                            0
                        }
                    } else {
                        0
                    };
                    self.current_pos =
                        leaf.gallop_index(&*data, start_pos, min, &mut self.current_record);
                    return Ok(());
                }
                drop(data);
                // `min` lies strictly beyond `current_leaf`; try adjacent sibling leaf then root
                return self.seek_past_current_leaf(min);
            }
        }

        self.descend_from_root(min)
    }

    /// Returns the next record in `[current, max]` without advancing the iterator position.
    pub fn peek(&mut self) -> Result<Option<Record<N>>> {
        if self.exhausted {
            return Ok(None);
        }

        loop {
            let Some(leaf) = self.current_leaf.as_mut() else {
                self.exhausted = true;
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
                    // Keep `current_leaf` and `current_pos` pinned for leaf-reusing `reposition()`
                    self.exhausted = true;
                    return Ok(None);
                }
            } else if leaf.has_next() {
                if let Err(e) = leaf.update_to_next_leaf(&self.buffer_manager) {
                    self.current_leaf = None;
                    self.exhausted = true;
                    return Err(e);
                }
                self.current_pos = 0;
                let data = leaf.page.read();
                leaf.set_redundant_record(&*data, &mut self.current_record);
            } else {
                self.current_leaf = None;
                self.exhausted = true;
                return Ok(None);
            }
        }
    }

    /// Advances past `current_leaf` to the first record `>= target`: checks the immediate sibling
    /// leaf first (avoiding root-to-leaf directory traversal on clustered cross-leaf steps),
    /// then falls back to an `O(log_B N)` root descent on large skips.
    fn seek_past_current_leaf(&mut self, target: &Record<N>) -> Result<()> {
        if let Some(leaf) = self.current_leaf.as_mut() {
            if !leaf.has_next() {
                self.current_leaf = None;
                self.exhausted = true;
                return Ok(());
            }

            if let Err(e) = leaf.update_to_next_leaf(&self.buffer_manager) {
                self.current_leaf = None;
                self.exhausted = true;
                return Err(e);
            }
            self.current_pos = 0;

            let data = leaf.page.read();
            leaf.set_redundant_record(&*data, &mut self.current_record);
            if leaf.value_count > 0 {
                let mut last_rec = self.current_record;
                leaf.update_record(&*data, (leaf.value_count as usize) - 1, &mut last_rec);
                if *target <= last_rec {
                    self.current_pos = leaf.gallop_index(&*data, 0, target, &mut self.current_record);
                    return Ok(());
                }
            }
            if !leaf.has_next() {
                drop(data);
                self.current_leaf = None;
                self.exhausted = true;
                return Ok(());
            }
        }

        self.descend_from_root(target)
    }

    /// Advances the iterator forward to the first record `>= target` (bounded by `max`).
    ///
    /// Uses a zero-I/O galloping search from `current_pos` within the current leaf, checks the
    /// immediate sibling leaf on 1-leaf boundary crossings, and falls back to an `O(log_B N)`
    /// root descent when skipping across multiple leaves.
    pub fn seek(&mut self, target: &Record<N>) -> Result<()> {
        if self.exhausted || *target > self.max || self.current_leaf.is_none() {
            self.exhausted = true;
            return Ok(());
        }

        // Fast path 1: target lies within the current leaf (gallop from `current_pos`)
        if let Some(leaf) = self.current_leaf.as_ref()
            && leaf.value_count > 0
        {
            let data = leaf.page.read();
            let mut last_rec = self.current_record;
            leaf.update_record(&*data, (leaf.value_count as usize) - 1, &mut last_rec);
            if *target <= last_rec {
                self.current_pos =
                    leaf.gallop_index(&*data, self.current_pos, target, &mut self.current_record);
                return Ok(());
            }
        }

        // Fast path 2 (adjacent sibling leaf) + cross-leaf root descent fallback
        self.seek_past_current_leaf(target)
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
