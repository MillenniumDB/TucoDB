use std::sync::Arc;

use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::leaf::{BPlusTreeLeaf, SearchLeafResult};
use crate::storage::bplus_tree::record::Record;
use crate::storage::bplus_tree::split::BPlusTreeSplit;
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PAGE_SIZE, PageGuard, PageId};

/// Represents an internal directory node stored in a 4096-byte page.
///
/// Page layout:
/// - [0..4]: `key_count: u32` (little-endian)
/// - [4..4 + (max_records + 1) * 4]: `children: [i32; max_records + 1]` (little-endian)
/// - [offset..]: `keys: [Record<N>; max_records]`
pub struct BPlusTreeDir<const N: usize> {
    pub(crate) page: PageGuard,
}

impl<const N: usize> BPlusTreeDir<N> {
    pub const MAX_RECORDS: usize = (PAGE_SIZE - 4) / (N + 4);
    pub const CHILDREN_OFFSET: usize = 4;
    pub const KEYS_OFFSET: usize = 4 + (Self::MAX_RECORDS + 1) * 4;

    pub fn new(page: PageGuard) -> Self {
        Self { page }
    }

    pub fn page_id(&self) -> PageId {
        self.page.page_id()
    }

    pub fn node_key_count(data: &[u8]) -> u32 {
        u32::from_le_bytes(data[0..4].try_into().unwrap())
    }

    pub fn set_node_key_count(data: &mut [u8], count: u32) {
        data[0..4].copy_from_slice(&count.to_le_bytes());
    }

    pub fn node_child(data: &[u8], index: usize) -> i32 {
        assert!(index <= Self::MAX_RECORDS);
        let start = Self::CHILDREN_OFFSET + index * 4;
        i32::from_le_bytes(data[start..start + 4].try_into().unwrap())
    }

    pub fn set_node_child(data: &mut [u8], index: usize, child: i32) {
        assert!(index <= Self::MAX_RECORDS);
        let start = Self::CHILDREN_OFFSET + index * 4;
        data[start..start + 4].copy_from_slice(&child.to_le_bytes());
    }

    pub fn node_key(data: &[u8], index: usize) -> Record<N> {
        assert!(index < Self::MAX_RECORDS);
        let start = Self::KEYS_OFFSET + index * N;
        Record::from_slice(&data[start..start + N])
    }

    pub fn set_node_key(data: &mut [u8], index: usize, key: &Record<N>) {
        assert!(index < Self::MAX_RECORDS);
        let start = Self::KEYS_OFFSET + index * N;
        data[start..start + N].copy_from_slice(key.as_bytes());
    }

    /// Binary search for child branch corresponding to `record`.
    pub fn search_child_index_in(data: &[u8], record: &Record<N>) -> usize {
        let key_count = Self::node_key_count(data) as usize;
        if key_count == 0 {
            return 0;
        }

        let mut dir_from = 0;
        let mut dir_to = key_count;

        while dir_from < dir_to {
            let middle_dir = (dir_from + dir_to).div_ceil(2);
            let middle_record = middle_dir - 1;
            let k = Self::node_key(data, middle_record);

            if *record < k {
                dir_to = middle_record;
            } else {
                dir_from = middle_record + 1;
            }
        }
        dir_from
    }

    pub fn key_count(&self, data: &[u8]) -> u32 {
        Self::node_key_count(data)
    }

    pub fn set_key_count(&self, data: &mut [u8], count: u32) {
        Self::set_node_key_count(data, count);
    }

    pub fn get_child(&self, data: &[u8], index: usize) -> i32 {
        Self::node_child(data, index)
    }

    pub fn set_child(&self, data: &mut [u8], index: usize, child: i32) {
        Self::set_node_child(data, index, child);
    }

    pub fn get_key(&self, data: &[u8], index: usize) -> Record<N> {
        Self::node_key(data, index)
    }

    pub fn set_key(&self, data: &mut [u8], index: usize, key: &Record<N>) {
        Self::set_node_key(data, index, key);
    }

    pub fn search_child_index(&self, data: &[u8], record: &Record<N>) -> usize {
        Self::search_child_index_in(data, record)
    }

    /// Traverses down to the leaf node that would contain `min`.
    pub fn search_leaf(
        &self,
        buffer_manager: &Arc<BufferManager>,
        min: &Record<N>,
    ) -> Result<SearchLeafResult<N>> {
        let data = self.page.read();
        let dir_index = self.search_child_index(&*data, min);
        let child_ptr = self.get_child(&*data, dir_index);
        drop(data);

        if child_ptr < 0 {
            let child_page_num = (-child_ptr) as u32;
            let child_page =
                buffer_manager.get_page(PageId::new(self.page.graph_id(), child_page_num))?;
            let child_dir = BPlusTreeDir::<N>::new(child_page);
            child_dir.search_leaf(buffer_manager, min)
        } else {
            let child_page_num = child_ptr as u32;
            let child_page =
                buffer_manager.get_page(PageId::new(self.page.graph_id(), child_page_num))?;
            let child_leaf = BPlusTreeLeaf::<N>::new(child_page);
            let leaf_data = child_leaf.page.read();
            let result_index = child_leaf.search_index(&*leaf_data, min);
            drop(leaf_data);

            Ok(SearchLeafResult {
                leaf: child_leaf,
                result_index,
            })
        }
    }

    /// Deletes a record by descending down to the appropriate leaf.
    pub fn delete_record(
        &mut self,
        buffer_manager: &Arc<BufferManager>,
        record: &Record<N>,
    ) -> Result<bool> {
        let data = self.page.read();
        let dir_index = self.search_child_index(&*data, record);
        let child_ptr = self.get_child(&*data, dir_index);
        drop(data);

        if child_ptr < 0 {
            let child_page_num = (-child_ptr) as u32;
            let child_page =
                buffer_manager.get_page(PageId::new(self.page.graph_id(), child_page_num))?;
            let mut child_dir = BPlusTreeDir::<N>::new(child_page);
            child_dir.delete_record(buffer_manager, record)
        } else {
            let child_page_num = child_ptr as u32;
            let child_page =
                buffer_manager.get_page(PageId::new(self.page.graph_id(), child_page_num))?;
            let mut child_leaf = BPlusTreeLeaf::<N>::new(child_page);
            Ok(child_leaf.delete_record(record))
        }
    }

    /// Inserts a record into the subtree rooted at this directory.
    pub fn insert(
        &mut self,
        buffer_manager: &Arc<BufferManager>,
        root_page_id: PageId,
        record: &Record<N>,
    ) -> Result<Option<BPlusTreeSplit<N>>> {
        let (_dir_index, child_ptr) = {
            let data = self.page.read();
            let idx = self.search_child_index(&*data, record);
            let ptr = self.get_child(&*data, idx);
            (idx, ptr)
        };

        let split = if child_ptr < 0 {
            let child_page_num = (-child_ptr) as u32;
            let child_page =
                buffer_manager.get_page(PageId::new(self.page.graph_id(), child_page_num))?;
            let mut child_dir = BPlusTreeDir::<N>::new(child_page);
            child_dir.insert(buffer_manager, root_page_id, record)?
        } else {
            let child_page_num = child_ptr as u32;
            let child_page =
                buffer_manager.get_page(PageId::new(self.page.graph_id(), child_page_num))?;
            let mut child_leaf = BPlusTreeLeaf::<N>::new(child_page);
            child_leaf.insert(buffer_manager, record)?
        };

        let Some(split) = split else {
            return Ok(None);
        };

        // Split occurred in child, incorporate into this directory node
        let mut data = self.page.write();
        let key_count = self.key_count(&*data) as usize;

        // Build list of current keys and children
        let mut current_keys = Vec::with_capacity(key_count + 2);
        let mut current_children = Vec::with_capacity(key_count + 3);

        for i in 0..key_count {
            current_keys.push(self.get_key(&*data, i));
        }
        for i in 0..=key_count {
            current_children.push(self.get_child(&*data, i));
        }

        // Insert first split element
        let split_idx = self.search_child_index(&*data, &split.record);
        current_keys.insert(split_idx, split.record);
        current_children.insert(split_idx + 1, split.encoded_page_number);

        // If double split, insert second split element
        if split.double_split {
            let split_idx2 = current_keys
                .iter()
                .position(|k| split.record2 < *k)
                .unwrap_or(current_keys.len());
            current_keys.insert(split_idx2, split.record2);
            current_children.insert(split_idx2 + 1, split.encoded_page_number2);
        }

        let new_key_count = current_keys.len();

        // Case A: Fits in this directory node
        if new_key_count <= Self::MAX_RECORDS {
            self.set_key_count(&mut *data, new_key_count as u32);
            for (i, k) in current_keys.iter().enumerate() {
                self.set_key(&mut *data, i, k);
            }
            for (i, &c) in current_children.iter().enumerate() {
                self.set_child(&mut *data, i, c);
            }
            return Ok(None);
        }

        // Case B: Directory node is full and needs split!
        let mid = new_key_count / 2;
        let promoted_key = current_keys[mid];

        let left_keys = &current_keys[0..mid];
        let left_children = &current_children[0..=mid];

        let right_keys = &current_keys[mid + 1..];
        let right_children = &current_children[mid + 1..];

        // Subcase B1: This node is ROOT
        if self.page.page_id() == root_page_id {
            let left_page = buffer_manager.allocate_page(self.page.graph_id())?;
            let left_page_num = left_page.page_number();

            let right_page = buffer_manager.allocate_page(self.page.graph_id())?;
            let right_page_num = right_page.page_number();

            // Populate left directory node
            {
                let mut l_data = left_page.write();
                Self::set_node_key_count(&mut *l_data, left_keys.len() as u32);
                for (i, k) in left_keys.iter().enumerate() {
                    Self::set_node_key(&mut *l_data, i, k);
                }
                for (i, &c) in left_children.iter().enumerate() {
                    Self::set_node_child(&mut *l_data, i, c);
                }
            }

            // Populate right directory node
            {
                let mut r_data = right_page.write();
                Self::set_node_key_count(&mut *r_data, right_keys.len() as u32);
                for (i, k) in right_keys.iter().enumerate() {
                    Self::set_node_key(&mut *r_data, i, k);
                }
                for (i, &c) in right_children.iter().enumerate() {
                    Self::set_node_child(&mut *r_data, i, c);
                }
            }

            // Update root: exactly 1 key and 2 children pointing to left and right dirs
            self.set_key_count(&mut *data, 1);
            self.set_child(&mut *data, 0, -(left_page_num as i32));
            self.set_key(&mut *data, 0, &promoted_key);
            self.set_child(&mut *data, 1, -(right_page_num as i32));

            Ok(None)
        } else {
            // Subcase B2: This node is NOT root, split and promote to parent
            let right_page = buffer_manager.allocate_page(self.page.graph_id())?;
            let right_page_num = right_page.page_number();

            // Populate right directory node
            {
                let mut r_data = right_page.write();
                Self::set_node_key_count(&mut *r_data, right_keys.len() as u32);
                for (i, k) in right_keys.iter().enumerate() {
                    Self::set_node_key(&mut *r_data, i, k);
                }
                for (i, &c) in right_children.iter().enumerate() {
                    Self::set_node_child(&mut *r_data, i, c);
                }
            }

            // Update this (left) directory node
            self.set_key_count(&mut *data, left_keys.len() as u32);
            for (i, k) in left_keys.iter().enumerate() {
                self.set_key(&mut *data, i, k);
            }
            for (i, &c) in left_children.iter().enumerate() {
                self.set_child(&mut *data, i, c);
            }

            Ok(Some(BPlusTreeSplit::single(
                promoted_key,
                -(right_page_num as i32),
            )))
        }
    }

    /// Verifies tree consistency (key ordering and parent-child consistency).
    pub fn check(&self, buffer_manager: &Arc<BufferManager>) -> Result<()> {
        let data = self.page.read();
        let key_count = self.key_count(&*data) as usize;

        if key_count > Self::MAX_RECORDS {
            return Err(DatabaseError::TreeIntegrity(format!(
                "Dir page {}: key_count ({}) exceeds MAX_RECORDS ({})",
                self.page.page_number(),
                key_count,
                Self::MAX_RECORDS
            )));
        }

        // Check key order
        for i in 1..key_count {
            let x = self.get_key(&*data, i - 1);
            let y = self.get_key(&*data, i);
            if y <= x {
                return Err(DatabaseError::TreeIntegrity(format!(
                    "Dir page {}: bad key order at index {}: {:?} <= {:?}",
                    self.page.page_number(),
                    i,
                    y,
                    x
                )));
            }
        }

        // Recursively check all children
        for i in 0..=key_count {
            let child_ptr = self.get_child(&*data, i);
            if child_ptr < 0 {
                let child_page_num = (-child_ptr) as u32;
                let child_page =
                    buffer_manager.get_page(PageId::new(self.page.graph_id(), child_page_num))?;
                let child_dir = BPlusTreeDir::<N>::new(child_page);
                child_dir.check(buffer_manager)?;
            } else {
                let child_page_num = child_ptr as u32;
                let child_page =
                    buffer_manager.get_page(PageId::new(self.page.graph_id(), child_page_num))?;
                let child_leaf = BPlusTreeLeaf::<N>::new(child_page);
                child_leaf.check()?;
            }
        }

        Ok(())
    }

    /// Used for cardinality estimation: gathers branch indices down to `record`.
    pub fn get_branch_indexes(
        &self,
        buffer_manager: &Arc<BufferManager>,
        record: &Record<N>,
        idxs: &mut Vec<usize>,
    ) -> Result<()> {
        let data = self.page.read();
        let dir_index = self.search_child_index(&*data, record);
        let child_ptr = self.get_child(&*data, dir_index);
        drop(data);

        idxs.push(dir_index);
        if child_ptr < 0 {
            let child_page_num = (-child_ptr) as u32;
            let child_page =
                buffer_manager.get_page(PageId::new(self.page.graph_id(), child_page_num))?;
            let child_dir = BPlusTreeDir::<N>::new(child_page);
            child_dir.get_branch_indexes(buffer_manager, record, idxs)?;
        }
        Ok(())
    }

    /// Recursively collects all page numbers belonging to this directory subtree (including leaves).
    pub fn collect_all_pages(
        &self,
        buffer_manager: &Arc<BufferManager>,
        out: &mut Vec<u32>,
    ) -> Result<()> {
        let graph_id = self.page.graph_id();
        out.push(self.page.page_number());

        let children: Vec<i32> = {
            let data = self.page.read();
            let key_count = self.key_count(&*data) as usize;
            (0..=key_count).map(|i| self.get_child(&*data, i)).collect()
        };

        for child_ptr in children {
            if child_ptr < 0 {
                let child_page_num = (-child_ptr) as u32;
                let child_page = buffer_manager.get_page(PageId::new(graph_id, child_page_num))?;
                let child_dir = BPlusTreeDir::<N>::new(child_page);
                child_dir.collect_all_pages(buffer_manager, out)?;
            } else if child_ptr > 0 {
                out.push(child_ptr as u32);
            }
        }
        Ok(())
    }
}
