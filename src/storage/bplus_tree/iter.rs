use std::sync::Arc;

use crate::error::Result;
use crate::storage::bplus_tree::leaf::{BPlusTreeLeaf, SearchLeafResult};
use crate::storage::bplus_tree::record::Record;
use crate::storage::buffer_manager::BufferManager;

/// Iterator over a range of records in the B+Tree from `min` up to `max` (inclusive).
pub struct BptIter<const N: usize> {
    buffer_manager: Arc<BufferManager>,
    current_leaf: Option<BPlusTreeLeaf<N>>,
    current_pos: usize,
    current_record: Record<N>,
    max: Record<N>,
}

impl<const N: usize> std::fmt::Debug for BptIter<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BptIter")
            .field("current_pos", &self.current_pos)
            .field("current_record", &self.current_record)
            .field("max", &self.max)
            .finish()
    }
}

impl<const N: usize> BptIter<N> {
    pub fn new(
        buffer_manager: Arc<BufferManager>,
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
            current_leaf: Some(search_result.leaf),
            current_pos: search_result.result_index,
            current_record,
            max,
        }
    }
}

impl<const N: usize> Iterator for BptIter<N> {
    type Item = Result<Record<N>>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let leaf = self.current_leaf.as_mut()?;

            if self.current_pos < leaf.value_count as usize {
                {
                    let data = leaf.page.read();
                    leaf.update_record(&*data, self.current_pos, &mut self.current_record);
                }

                if self.current_record <= self.max {
                    self.current_pos += 1;
                    return Some(Ok(self.current_record));
                } else {
                    // Record exceeded max bound, range iteration finished
                    self.current_leaf = None;
                    return None;
                }
            } else if leaf.has_next() {
                if let Err(e) = leaf.update_to_next_leaf(&self.buffer_manager) {
                    self.current_leaf = None;
                    return Some(Err(e));
                }
                self.current_pos = 0;
                let data = leaf.page.read();
                leaf.set_redundant_record(&*data, &mut self.current_record);
            } else {
                self.current_leaf = None;
                return None;
            }
        }
    }
}
