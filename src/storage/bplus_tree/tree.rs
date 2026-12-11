use std::sync::Arc;

use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::bulk_load::{self, BulkLoadResult, StatsProcessor};
use crate::storage::bplus_tree::dir::BPlusTreeDir;
use crate::storage::bplus_tree::iter::{BptIter, BptRevIter};
use crate::storage::bplus_tree::record::Record;
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PAGE_SIZE, PageId};

/// A high-performance B+Tree implementation with byte-level prefix compression.
/// Parameterized by record byte size `N`.
#[derive(Clone, Debug)]
pub struct BPlusTree<const N: usize> {
    buffer_manager: Arc<BufferManager>,
    pub root_page_id: PageId,
}

impl<const N: usize> BPlusTree<N> {
    pub const LEAF_MAX_RECORDS: usize = (PAGE_SIZE - 8) / N;
    pub const DIR_MAX_RECORDS: usize = BPlusTreeDir::<N>::MAX_RECORDS;

    /// Builds a dense B+Tree bottom-up from an iterator of pre-sorted records, writing pages to `writer`.
    pub fn bulk_load<I, W, S>(
        writer: &mut W,
        records: I,
        first_leaf_page: u32,
        stat_processor: S,
    ) -> Result<BulkLoadResult>
    where
        I: IntoIterator<Item = Record<N>>,
        W: std::io::Write,
        S: StatsProcessor<N>,
    {
        bulk_load::bulk_load(writer, records, first_leaf_page, stat_processor)
    }

    /// Builds a dense B+Tree bottom-up directly inside `buffer_manager` (transactional, supporting
    /// non-contiguous recycled pages) from an iterator of pre-sorted records.
    pub fn bulk_load_into_buffer_manager<I>(
        buffer_manager: Arc<BufferManager>,
        graph_id: u32,
        records: I,
    ) -> Result<(Self, BulkLoadResult)>
    where
        I: IntoIterator<Item = Record<N>>,
    {
        let (root_page_id, res) =
            bulk_load::bulk_load_into_buffer_manager(&buffer_manager, graph_id, records)?;
        Ok((
            Self {
                buffer_manager,
                root_page_id,
            },
            res,
        ))
    }

    /// Initializes a new B+Tree on the given graph file, creating an initial root directory
    /// page and an initial leaf page.
    pub fn create(buffer_manager: Arc<BufferManager>, graph_id: u32) -> Result<Self> {
        let root_page = buffer_manager.allocate_page(graph_id)?;
        let root_page_id = root_page.page_id();

        let leaf_page = buffer_manager.allocate_page(graph_id)?;
        let leaf_page_num = leaf_page.page_number();

        // Initialize root directory: key_count = 0, child[0] = leaf_page_num
        {
            let mut data = root_page.write();
            BPlusTreeDir::<N>::set_node_key_count(&mut *data, 0);
            BPlusTreeDir::<N>::set_node_child(&mut *data, 0, leaf_page_num as i32);
        }

        // Initialize empty leaf: value_count = 0, next_leaf = 0
        {
            let mut data = leaf_page.write();
            data[0..4].copy_from_slice(&0u32.to_le_bytes());
            data[4..8].copy_from_slice(&0u32.to_le_bytes());
        }

        Ok(Self {
            buffer_manager,
            root_page_id,
        })
    }

    /// Opens an existing B+Tree given its root PageId.
    pub fn open(buffer_manager: Arc<BufferManager>, root_page_id: PageId) -> Self {
        Self {
            buffer_manager,
            root_page_id,
        }
    }

    /// Inserts a record into the B+Tree.
    /// Returns `Ok(true)` if inserted, or `Ok(false)` if the record already exists.
    pub fn insert(&self, record: &Record<N>) -> Result<bool> {
        let root_page = self.buffer_manager.get_page(self.root_page_id)?;
        let mut root_dir = BPlusTreeDir::<N>::new(root_page);

        match root_dir.insert(&self.buffer_manager, self.root_page_id, record) {
            Ok(_) => Ok(true),
            Err(DatabaseError::DuplicateRecord) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Deletes a record from the B+Tree.
    /// Returns `Ok(true)` if deleted, `Ok(false)` if the record was not present.
    pub fn delete(&self, record: &Record<N>) -> Result<bool> {
        let root_page = self.buffer_manager.get_page(self.root_page_id)?;
        let mut root_dir = BPlusTreeDir::<N>::new(root_page);
        root_dir.delete_record(&self.buffer_manager, record)
    }

    /// Returns an iterator over records in the range `[min, max]` inclusive.
    pub fn get_range(&self, min: &Record<N>, max: &Record<N>) -> Result<BptIter<N>> {
        let root_page = self.buffer_manager.get_page(self.root_page_id)?;
        let root_dir = BPlusTreeDir::<N>::new(root_page.clone());
        let search_res = root_dir.search_leaf_with_parent(&self.buffer_manager, min)?;
        Ok(BptIter::new_with_parent(
            self.buffer_manager.clone(),
            root_page,
            search_res,
            *max,
        ))
    }

    /// Returns the first record in `[min, max]`, if any. Cheaper than `get_range(..).next()`
    /// for point probes: a plain root-to-leaf descent without parent-directory tracking.
    pub fn first_in_range(&self, min: &Record<N>, max: &Record<N>) -> Result<Option<Record<N>>> {
        let root_page = self.buffer_manager.get_page(self.root_page_id)?;
        let search_res =
            BPlusTreeDir::<N>::new(root_page).search_leaf(&self.buffer_manager, min)?;
        BptIter::new(
            self.buffer_manager.clone(),
            self.root_page_id,
            search_res,
            *max,
        )
        .peek()
    }

    /// Returns a descending iterator over records in the range `[min, max]` inclusive.
    pub fn get_range_rev(&self, min: &Record<N>, max: &Record<N>) -> Result<BptRevIter<N>> {
        let root_page = self.buffer_manager.get_page(self.root_page_id)?;
        BptRevIter::new(self.buffer_manager.clone(), root_page, *min, max)
    }

    /// Validates the structural integrity of the entire B+Tree.
    pub fn check(&self) -> Result<()> {
        let root_page = self.buffer_manager.get_page(self.root_page_id)?;
        let root_dir = BPlusTreeDir::<N>::new(root_page);
        root_dir.check(&self.buffer_manager)
    }

    /// Estimates the number of records between `min` and `max`.
    pub fn estimate_records(&self, min: &Record<N>, max: &Record<N>) -> Result<f64> {
        let root_page = self.buffer_manager.get_page(self.root_page_id)?;
        let root_dir = BPlusTreeDir::<N>::new(root_page);

        let mut min_idxs = Vec::new();
        let mut max_idxs = Vec::new();

        root_dir.get_branch_indexes(&self.buffer_manager, min, &mut min_idxs)?;
        root_dir.get_branch_indexes(&self.buffer_manager, max, &mut max_idxs)?;

        assert_eq!(min_idxs.len(), max_idxs.len());
        if min_idxs.is_empty() {
            return Ok(0.0);
        }

        let mut estimated_min = 0.0;
        let mut estimated_max = 0.0;
        let mut current_exponent = (max_idxs.len() - 1) as i32;

        let base = (Self::DIR_MAX_RECORDS + 1) as f64;

        for i in 0..min_idxs.len() {
            let factor = base.powi(current_exponent);
            estimated_min += min_idxs[i] as f64 * factor;
            estimated_max += max_idxs[i] as f64 * factor;
            current_exponent -= 1;
        }

        Ok(1.0 + (estimated_max - estimated_min) * (Self::LEAF_MAX_RECORDS as f64))
    }

    /// Collects all page numbers (directory and leaf pages) belonging to this B+Tree.
    pub fn collect_all_pages(&self) -> Result<Vec<u32>> {
        let root_page = self.buffer_manager.get_page(self.root_page_id)?;
        let root_dir = BPlusTreeDir::<N>::new(root_page);
        let mut pages = Vec::new();
        root_dir.collect_all_pages(&self.buffer_manager, &mut pages)?;
        Ok(pages)
    }
}
