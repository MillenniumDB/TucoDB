use std::sync::Arc;

use crate::error::Result;
use crate::storage::bplus_tree::dir::BPlusTreeDir;
use crate::storage::bplus_tree::leaf::{BPlusTreeLeaf, SearchLeafResult};
use crate::storage::bplus_tree::record::Record;
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::PageId;

/// Iterator over a range of records in the B+Tree from `min` up to `max` (inclusive),
/// supporting both sequential `next()` and logarithmic `seek(target)` for Leapfrog Triejoin.
pub struct BptIter<const N: usize> {
    buffer_manager: Arc<BufferManager>,
    root_page_id: PageId,
    current_leaf: Option<BPlusTreeLeaf<N>>,
    current_pos: usize,
    current_record: Record<N>,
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
                leaf.set_redundant_record(&*data, &mut self.current_record);
            } else {
                self.current_leaf = None;
                return Ok(None);
            }
        }
    }

    /// Advances the iterator forward to the first record `>= target` (bounded by `max`).
    ///
    /// Uses a zero-I/O binary search within the current leaf whenever `target` falls within it,
    /// and falls back to an `O(log_B N)` root descent when skipping across leaves.
    pub fn seek(&mut self, target: &Record<N>) -> Result<()> {
        if *target > self.max || self.current_leaf.is_none() {
            self.current_leaf = None;
            return Ok(());
        }

        // Fast path: check if target lies within the current leaf
        if let Some(leaf) = self.current_leaf.as_ref()
            && leaf.value_count > 0
        {
            let data = leaf.page.read();
            let mut last_rec = self.current_record;
            leaf.update_record(&*data, (leaf.value_count as usize) - 1, &mut last_rec);
            if *target <= last_rec {
                let idx = leaf.search_index(&*data, target);
                if idx > self.current_pos {
                    self.current_pos = idx;
                }
                return Ok(());
            }
        }

        // Cross-leaf fallback: logarithmic B+Tree descent from root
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
