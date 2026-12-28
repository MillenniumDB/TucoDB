use std::sync::Arc;

use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::bitset::BitSet;
use crate::storage::bplus_tree::bulk_load::{self, BulkLoadResult, StatsProcessor};
use crate::storage::bplus_tree::dir::BPlusTreeDir;
use crate::storage::bplus_tree::iter::{BptIter, BptRevIter};
use crate::storage::bplus_tree::leaf::BPlusTreeLeaf;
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

    /// Walks the whole tree and checks its structure, more thoroughly than [`Self::check`]:
    /// - every node's keys are strictly ascending and fit the page;
    /// - every key lies within the bounds its ancestors' separators give it (child `i` of a
    ///   directory holds records `r` with `key[i-1] <= r < key[i]`);
    /// - every leaf is at the same depth, and no page is reachable twice;
    /// - the leaves' `next_leaf` links follow their key order, the last one being 0.
    ///
    /// Returns the number of records and every page of the tree.
    pub fn verify(&self) -> Result<TreeReport> {
        let mut walk = Walk::<N> {
            bm: &self.buffer_manager,
            graph_id: self.root_page_id.graph_id,
            report: TreeReport::default(),
            leaves: Vec::new(),
            leaf_depth: None,
        };
        walk.dir(self.root_page_id.page_number, None, None, 0)?;
        let Walk {
            mut report, leaves, ..
        } = walk;
        for pair in leaves.windows(2) {
            if pair[0].1 != pair[1].0 {
                return Err(integrity(format!(
                    "leaf {} links to {}, but the next leaf in key order is {}",
                    pair[0].0, pair[0].1, pair[1].0
                )));
            }
        }
        if let Some(&(last, next)) = leaves.last()
            && next != 0
        {
            return Err(integrity(format!(
                "last leaf {last} links to {next}, not 0"
            )));
        }
        let mut seen = report.pages.clone();
        seen.sort_unstable();
        if let Some(w) = seen.windows(2).find(|w| w[0] == w[1]) {
            return Err(integrity(format!("page {} is reachable twice", w[0])));
        }
        report.leaves = leaves.iter().map(|&(p, _)| p).collect();
        Ok(report)
    }

    /// Every record, in key order, read by walking the directories (not the leaf links, so a
    /// broken link does not hide records). Meant for checks, not queries.
    pub fn all_records(&self) -> Result<Vec<Record<N>>> {
        fn walk<const N: usize>(
            bm: &Arc<BufferManager>,
            graph_id: u32,
            ptr: i32,
            depth: usize,
            out: &mut Vec<Record<N>>,
        ) -> Result<()> {
            if depth > 64 {
                return Err(integrity("tree deeper than 64 (a cycle?)".into()));
            }
            let page = bm.get_page(PageId::new(graph_id, ptr.unsigned_abs()))?;
            if ptr < 0 {
                let children: Vec<i32> = {
                    let data = page.read();
                    let count = BPlusTreeDir::<N>::node_key_count(&*data) as usize;
                    (0..=count.min(BPlusTreeDir::<N>::MAX_RECORDS))
                        .map(|i| BPlusTreeDir::<N>::node_child(&*data, i))
                        .collect()
                };
                for c in children {
                    if c == 0 {
                        return Err(integrity("a directory has a child page 0".into()));
                    }
                    walk(bm, graph_id, c, depth + 1, out)?;
                }
            } else {
                let leaf = BPlusTreeLeaf::<N>::new(page);
                let data = leaf.page.read();
                out.extend((0..leaf.value_count as usize).map(|i| leaf.get_record(&*data, i)));
            }
            Ok(())
        }
        let mut out = Vec::new();
        walk(
            &self.buffer_manager,
            self.root_page_id.graph_id,
            -(self.root_page_id.page_number as i32),
            0,
            &mut out,
        )?;
        Ok(out)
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

/// What [`BPlusTree::verify`] found.
#[derive(Debug, Default, Clone)]
pub struct TreeReport {
    /// Number of records.
    pub records: u64,
    /// Every page of the tree (directories and leaves), in walk order.
    pub pages: Vec<u32>,
    /// The leaf pages, in key order.
    pub leaves: Vec<u32>,
}

fn integrity(msg: String) -> DatabaseError {
    DatabaseError::TreeIntegrity(msg)
}

struct Walk<'a, const N: usize> {
    bm: &'a Arc<BufferManager>,
    graph_id: u32,
    report: TreeReport,
    /// `(page, next_leaf)` of each leaf, in key order.
    leaves: Vec<(u32, u32)>,
    leaf_depth: Option<usize>,
}

fn check_bounds<const N: usize>(
    what: &str,
    page: u32,
    r: &Record<N>,
    lo: Option<&Record<N>>,
    hi: Option<&Record<N>>,
) -> Result<()> {
    if lo.is_some_and(|lo| r < lo) || hi.is_some_and(|hi| r >= hi) {
        return Err(integrity(format!(
            "{what} page {page}: {r:?} outside its parent's bounds [{lo:?}, {hi:?})"
        )));
    }
    Ok(())
}

impl<const N: usize> Walk<'_, N> {
    fn dir(
        &mut self,
        page_num: u32,
        lo: Option<Record<N>>,
        hi: Option<Record<N>>,
        depth: usize,
    ) -> Result<()> {
        if depth > 64 {
            return Err(integrity(format!(
                "dir page {page_num}: tree deeper than 64 (a cycle?)"
            )));
        }
        self.report.pages.push(page_num);
        let (keys, children) = {
            let page = self.bm.get_page(PageId::new(self.graph_id, page_num))?;
            let data = page.read();
            let count = BPlusTreeDir::<N>::node_key_count(&*data) as usize;
            if count > BPlusTreeDir::<N>::MAX_RECORDS {
                return Err(integrity(format!(
                    "dir page {page_num}: {count} keys, more than {}",
                    BPlusTreeDir::<N>::MAX_RECORDS
                )));
            }
            let keys: Vec<Record<N>> = (0..count)
                .map(|i| BPlusTreeDir::<N>::node_key(&*data, i))
                .collect();
            let children: Vec<i32> = (0..=count)
                .map(|i| BPlusTreeDir::<N>::node_child(&*data, i))
                .collect();
            (keys, children)
        };
        for (i, k) in keys.iter().enumerate() {
            if i > 0 && *k <= keys[i - 1] {
                return Err(integrity(format!(
                    "dir page {page_num}: keys out of order at {i}"
                )));
            }
            check_bounds("dir", page_num, k, lo.as_ref(), hi.as_ref())?;
        }
        for (i, &child) in children.iter().enumerate() {
            let c_lo = if i == 0 { lo } else { Some(keys[i - 1]) };
            let c_hi = if i == keys.len() { hi } else { Some(keys[i]) };
            match child {
                c if c < 0 => self.dir(c.unsigned_abs(), c_lo, c_hi, depth + 1)?,
                0 => {
                    return Err(integrity(format!(
                        "dir page {page_num}: child {i} is page 0"
                    )));
                }
                c => self.leaf(c as u32, c_lo, c_hi, depth + 1)?,
            }
        }
        Ok(())
    }

    fn leaf(
        &mut self,
        page_num: u32,
        lo: Option<Record<N>>,
        hi: Option<Record<N>>,
        depth: usize,
    ) -> Result<()> {
        if *self.leaf_depth.get_or_insert(depth) != depth {
            return Err(integrity(format!(
                "leaf page {page_num} at depth {depth}, other leaves at {}",
                self.leaf_depth.unwrap()
            )));
        }
        self.report.pages.push(page_num);
        let page = self.bm.get_page(PageId::new(self.graph_id, page_num))?;
        {
            let data = page.read();
            let value_count = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
            let redundant = BitSet::<N>::from_bytes(&data[8..8 + BitSet::<N>::BYTES]).count_ones();
            let needed = 8 + BitSet::<N>::BYTES + redundant + value_count * (N - redundant);
            if redundant > N || needed > data.len() {
                return Err(integrity(format!(
                    "leaf page {page_num}: {value_count} records need {needed} bytes"
                )));
            }
        }
        let leaf = BPlusTreeLeaf::<N>::new(page);
        leaf.check()?;
        let data = leaf.page.read();
        let n = leaf.value_count as usize;
        if n > 0 {
            check_bounds(
                "leaf",
                page_num,
                &leaf.get_record(&*data, 0),
                lo.as_ref(),
                hi.as_ref(),
            )?;
            check_bounds(
                "leaf",
                page_num,
                &leaf.get_record(&*data, n - 1),
                lo.as_ref(),
                hi.as_ref(),
            )?;
        }
        self.report.records += n as u64;
        self.leaves.push((page_num, leaf.next_leaf));
        Ok(())
    }
}
