use std::io::Write;
use std::sync::Arc;

use crate::error::Result;
use crate::storage::bplus_tree::bitset::BitSet;
use crate::storage::bplus_tree::dir::BPlusTreeDir;
use crate::storage::bplus_tree::leaf::BPlusTreeLeaf;
use crate::storage::bplus_tree::record::Record;
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PAGE_SIZE, PageGuard, PageId};

/// Trait for inspecting or counting records during bulk loading on the fly.
pub trait StatsProcessor<const N: usize> {
    fn process_tuple(&mut self, tuple: &Record<N>);
}

impl<const N: usize, T: StatsProcessor<N>> StatsProcessor<N> for &mut T {
    #[inline(always)]
    fn process_tuple(&mut self, tuple: &Record<N>) {
        (**self).process_tuple(tuple);
    }
}

/// A no-op statistics processor.
pub struct NoStat;

impl<const N: usize> StatsProcessor<N> for NoStat {
    #[inline(always)]
    fn process_tuple(&mut self, _tuple: &Record<N>) {}
}

/// A statistics processor that collects counts by a 32-bit ID prefix in bytes 0..4 (big-endian).
#[derive(Debug, Clone, Default)]
pub struct DictCountStat {
    pub total: u64,
    pub current_count: u64,
    pub current_id: u32,
    pub valid_current: bool,
    pub counts: std::collections::HashMap<u32, u64>,
}

impl DictCountStat {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn finish(&mut self) {
        if self.valid_current && self.current_count > 0 {
            self.counts.insert(self.current_id, self.current_count);
            self.valid_current = false;
        }
    }
}

impl<const N: usize> StatsProcessor<N> for DictCountStat {
    fn process_tuple(&mut self, tuple: &Record<N>) {
        assert!(N >= 4, "DictCountStat requires N >= 4");
        self.total += 1;
        let id = u32::from_be_bytes(tuple[0..4].try_into().unwrap());

        if self.valid_current && id == self.current_id {
            self.current_count += 1;
        } else {
            if self.valid_current {
                self.counts.insert(self.current_id, self.current_count);
            } else {
                self.valid_current = true;
            }
            self.current_id = id;
            self.current_count = 1;
        }
    }
}

/// Results of a B+Tree bulk loading operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BulkLoadResult {
    /// The page number of the B+Tree root on disk.
    pub root_page_number: u32,
    /// Total number of leaf pages written.
    pub leaf_pages_count: u32,
    /// Total number of directory pages written.
    pub dir_pages_count: u32,
    /// Total number of pages written (`leaf_pages_count + dir_pages_count`).
    pub total_pages: u32,
}

/// Sequentially formats and writes compressed leaf pages for bottom-up B+Tree loading.
pub struct BptLeafWriter<const N: usize> {
    buffer: [u8; PAGE_SIZE],
}

impl<const N: usize> Default for BptLeafWriter<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> BptLeafWriter<N> {
    pub fn new() -> Self {
        Self {
            buffer: [0u8; PAGE_SIZE],
        }
    }

    /// Formats a single compressed leaf block directly into `dst` (must be `PAGE_SIZE` bytes).
    pub fn write_block_to_slice(
        dst: &mut [u8],
        records: &[Record<N>],
        bitset: BitSet<N>,
        next_leaf: u32,
    ) {
        assert!(
            !records.is_empty(),
            "Cannot write empty block via write_block_to_slice"
        );

        let n_records = records.len() as u32;
        dst[0..4].copy_from_slice(&n_records.to_le_bytes());
        dst[4..8].copy_from_slice(&next_leaf.to_le_bytes());

        bitset.to_bytes(&mut dst[8..8 + BitSet::<N>::BYTES]);

        let first_record = &records[0];
        let mut pos = 8 + BitSet::<N>::BYTES;
        let bits = bitset.raw_bits();

        // Write redundant bytes and collect active (non-redundant) column indices once per page
        let mut active = [0usize; N];
        let mut active_len = 0usize;
        for i in 0..N {
            if (bits & (1u64 << i)) != 0 {
                dst[pos] = first_record[i];
                pos += 1;
            } else {
                active[active_len] = i;
                active_len += 1;
            }
        }

        // Write non-redundant bytes of each record
        if active_len == N {
            for record in records {
                dst[pos..pos + N].copy_from_slice(&record.0);
                pos += N;
            }
        } else if active_len > 0 {
            let active_cols = &active[..active_len];
            for record in records {
                let rec = &record.0;
                for &j in active_cols {
                    dst[pos] = rec[j];
                    pos += 1;
                }
            }
        }

        // Zero only the unused tail of the 4 KB page
        if pos < dst.len() {
            dst[pos..].fill(0);
        }
    }

    /// Writes a single compressed leaf block to `writer`.
    pub fn write_block<W: Write>(
        &mut self,
        writer: &mut W,
        records: &[Record<N>],
        bitset: BitSet<N>,
        next_leaf: u32,
    ) -> Result<()> {
        Self::write_block_to_slice(&mut self.buffer, records, bitset, next_leaf);
        writer.write_all(&self.buffer)?;
        Ok(())
    }

    /// Writes an empty leaf page to `writer`.
    pub fn write_empty<W: Write>(&mut self, writer: &mut W) -> Result<()> {
        self.buffer.fill(0);
        let bitset = BitSet::<N>::all_set();
        bitset.to_bytes(&mut self.buffer[8..8 + BitSet::<N>::BYTES]);
        writer.write_all(&self.buffer)?;
        Ok(())
    }
}

#[derive(Debug)]
pub struct SplitData<const N: usize> {
    pub record: Option<Record<N>>,
    pub encoded_page_number: i32,
    pub need_split: bool,
}

/// Builds directory pages bottom-up in memory and flushes them sequentially to disk.
pub struct BptDirWriter<const N: usize> {
    pages: Vec<[u8; PAGE_SIZE]>,
}

impl<const N: usize> Default for BptDirWriter<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> BptDirWriter<N> {
    pub fn new() -> Self {
        Self {
            pages: vec![[0u8; PAGE_SIZE]],
        }
    }

    pub fn num_pages(&self) -> usize {
        self.pages.len()
    }

    /// Recursively inserts a leaf separator key into the directory hierarchy.
    pub fn bulk_insert(
        &mut self,
        record: &Record<N>,
        dir_page_idx: usize,
        leaf_page_number: i32,
    ) -> SplitData<N> {
        let key_count = BPlusTreeDir::<N>::node_key_count(&self.pages[dir_page_idx]);
        let last_child =
            BPlusTreeDir::<N>::node_child(&self.pages[dir_page_idx], key_count as usize);

        let split_data = if last_child < 0 {
            // Negative child means pointer to directory node
            self.bulk_insert(record, (-last_child) as usize, leaf_page_number)
        } else {
            // Non-negative child means pointer to leaf page
            SplitData {
                record: Some(*record),
                encoded_page_number: leaf_page_number,
                need_split: true,
            }
        };

        if split_data.need_split {
            let key_count = BPlusTreeDir::<N>::node_key_count(&self.pages[dir_page_idx]);
            if (key_count as usize) < BPlusTreeDir::<N>::MAX_RECORDS {
                // Case 1: Node has space, insert separator key and child pointer
                BPlusTreeDir::<N>::set_node_key(
                    &mut self.pages[dir_page_idx],
                    key_count as usize,
                    &split_data.record.unwrap(),
                );
                BPlusTreeDir::<N>::set_node_child(
                    &mut self.pages[dir_page_idx],
                    (key_count + 1) as usize,
                    split_data.encoded_page_number,
                );
                BPlusTreeDir::<N>::set_node_key_count(&mut self.pages[dir_page_idx], key_count + 1);
                SplitData {
                    record: None,
                    encoded_page_number: 0,
                    need_split: false,
                }
            } else if dir_page_idx != 0 {
                // Case 2: Non-root directory node split
                let new_page_idx = self.pages.len();
                let mut new_page = [0u8; PAGE_SIZE];
                BPlusTreeDir::<N>::set_node_key_count(&mut new_page, 0);
                BPlusTreeDir::<N>::set_node_child(&mut new_page, 0, split_data.encoded_page_number);
                self.pages.push(new_page);

                SplitData {
                    record: split_data.record,
                    encoded_page_number: -(new_page_idx as i32),
                    need_split: true,
                }
            } else {
                // Case 3: Root split (dir_page_idx == 0)
                let lhs_page_idx = self.pages.len();
                let rhs_page_idx = self.pages.len() + 1;

                let mut lhs_page = [0u8; PAGE_SIZE];
                lhs_page.copy_from_slice(&self.pages[0]);
                self.pages.push(lhs_page);

                let mut rhs_page = [0u8; PAGE_SIZE];
                BPlusTreeDir::<N>::set_node_key_count(&mut rhs_page, 0);
                BPlusTreeDir::<N>::set_node_child(&mut rhs_page, 0, split_data.encoded_page_number);
                self.pages.push(rhs_page);

                // Re-initialize root node (pages[0])
                self.pages[0].fill(0);
                BPlusTreeDir::<N>::set_node_key_count(&mut self.pages[0], 1);
                BPlusTreeDir::<N>::set_node_key(&mut self.pages[0], 0, &split_data.record.unwrap());
                BPlusTreeDir::<N>::set_node_child(&mut self.pages[0], 0, -(lhs_page_idx as i32));
                BPlusTreeDir::<N>::set_node_child(&mut self.pages[0], 1, -(rhs_page_idx as i32));

                SplitData {
                    record: None,
                    encoded_page_number: 0,
                    need_split: false,
                }
            }
        } else {
            SplitData {
                record: None,
                encoded_page_number: 0,
                need_split: false,
            }
        }
    }

    /// Patches child offsets and writes all directory pages sequentially to `writer`.
    /// Returns `(root_page_number, dir_pages_count)`.
    pub fn finish<W: Write>(
        mut self,
        writer: &mut W,
        dir_offset: u32,
        leaf_offset: u32,
    ) -> Result<(u32, u32)> {
        let dir_pages_count = self.pages.len() as u32;
        for i in 0..self.pages.len() {
            let key_count = BPlusTreeDir::<N>::node_key_count(&self.pages[i]);
            for j in 0..=(key_count as usize) {
                let child = BPlusTreeDir::<N>::node_child(&self.pages[i], j);
                if child < 0 {
                    // Pointer to directory page: in-memory it was `-idx`.
                    // On disk: `-(dir_offset + idx) = child - (dir_offset as i32)`.
                    BPlusTreeDir::<N>::set_node_child(
                        &mut self.pages[i],
                        j,
                        child - (dir_offset as i32),
                    );
                } else if child == 0 {
                    // Border case: pointer to the first leaf page
                    BPlusTreeDir::<N>::set_node_child(&mut self.pages[i], j, leaf_offset as i32);
                }
                // If child > 0 and != 0, it was already set to the absolute leaf page number
            }
            writer.write_all(&self.pages[i])?;
        }
        // Root directory page is always at index 0, so its disk page number is dir_offset
        Ok((dir_offset, dir_pages_count))
    }

    /// Allocates real pages through `buffer_manager` (which may be non-contiguous due to page
    /// recycling), patches all child pointers, and writes directory pages transactionally.
    /// Returns `(root_page_number, dir_pages_count)`.
    pub fn finish_into_buffer_manager(
        mut self,
        buffer_manager: &Arc<BufferManager>,
        graph_id: u32,
        first_leaf_page_num: u32,
    ) -> Result<(u32, u32)> {
        let dir_pages_count = self.pages.len() as u32;
        let mut allocated: Vec<PageGuard> = Vec::with_capacity(self.pages.len());
        let mut page_nums: Vec<u32> = Vec::with_capacity(self.pages.len());
        for _ in 0..self.pages.len() {
            let pg = buffer_manager.allocate_page(graph_id)?;
            page_nums.push(pg.page_number());
            allocated.push(pg);
        }

        for i in 0..self.pages.len() {
            let key_count = BPlusTreeDir::<N>::node_key_count(&self.pages[i]);
            for j in 0..=(key_count as usize) {
                let child = BPlusTreeDir::<N>::node_child(&self.pages[i], j);
                if child < 0 {
                    let idx = (-child) as usize;
                    BPlusTreeDir::<N>::set_node_child(
                        &mut self.pages[i],
                        j,
                        -(page_nums[idx] as i32),
                    );
                } else if child == 0 {
                    BPlusTreeDir::<N>::set_node_child(
                        &mut self.pages[i],
                        j,
                        first_leaf_page_num as i32,
                    );
                }
            }
            let mut dst = allocated[i].write();
            dst.copy_from_slice(&self.pages[i]);
        }

        Ok((page_nums[0], dir_pages_count))
    }
}

/// Bottom-up B+Tree bulk loader function.
/// Takes an iterator of pre-sorted records and writes a dense, split-free B+Tree to `writer`.
pub fn bulk_load<const N: usize, I, W, S>(
    writer: &mut W,
    records: I,
    first_leaf_page: u32,
    stat_processor: S,
) -> Result<BulkLoadResult>
where
    I: IntoIterator<Item = Record<N>>,
    W: Write,
    S: StatsProcessor<N>,
{
    bulk_load_fallible(
        writer,
        records.into_iter().map(Ok),
        first_leaf_page,
        stat_processor,
    )
}

/// Bottom-up B+Tree bulk loader accepting a fallible stream of pre-sorted records.
/// Streams records one leaf page at a time so datasets larger than RAM can be bulk-loaded.
pub fn bulk_load_fallible<const N: usize, I, W, S>(
    writer: &mut W,
    records: I,
    first_leaf_page: u32,
    mut stat_processor: S,
) -> Result<BulkLoadResult>
where
    I: IntoIterator<Item = Result<Record<N>>>,
    W: Write,
    S: StatsProcessor<N>,
{
    let mut iter = records.into_iter();
    let mut peeked: Option<Record<N>> = match iter.next() {
        Some(res) => Some(res?),
        None => None,
    };

    let mut leaf_writer = BptLeafWriter::<N>::new();
    let mut dir_writer = BptDirWriter::<N>::new();

    if peeked.is_none() {
        // Empty tree
        leaf_writer.write_empty(writer)?;
        let (root_page_number, dir_pages_count) =
            dir_writer.finish(writer, first_leaf_page + 1, first_leaf_page)?;
        return Ok(BulkLoadResult {
            root_page_number,
            leaf_pages_count: 1,
            dir_pages_count,
            total_pages: 1 + dir_pages_count,
        });
    }

    let mut leaf_records: Vec<Record<N>> = Vec::with_capacity(PAGE_SIZE / N.max(1) + 64);
    let mut current_leaf_page = first_leaf_page;
    let mut leaf_pages_count = 0u32;
    let all_bits = BitSet::<N>::all_set().raw_bits();
    let header_bytes = 8 + BitSet::<N>::BYTES;

    while let Some(first) = peeked.take() {
        peeked = match iter.next() {
            Some(res) => Some(res?),
            None => None,
        };

        leaf_records.clear();
        stat_processor.process_tuple(&first);
        leaf_records.push(first);
        let mut redundant_bits = all_bits;

        // Greedily accumulate records that fit in this leaf page
        while let Some(next_rec) = peeked {
            let mut test_bits = redundant_bits;
            let mut m = test_bits;
            while m != 0 {
                let i = m.trailing_zeros() as usize;
                m &= m - 1;
                if next_rec.0[i] != first.0[i] {
                    test_bits &= !(1u64 << i);
                }
            }
            let red_cnt = test_bits.count_ones() as usize;
            let size = header_bytes + red_cnt + (leaf_records.len() + 1) * (N - red_cnt);
            if size > PAGE_SIZE {
                break;
            }
            redundant_bits = test_bits;
            stat_processor.process_tuple(&next_rec);
            leaf_records.push(next_rec);
            peeked = match iter.next() {
                Some(res) => Some(res?),
                None => None,
            };
        }

        let bitset = BitSet::<N>::from_raw_bits(redundant_bits);
        let has_more = peeked.is_some();
        let next_leaf = if has_more { current_leaf_page + 1 } else { 0 };

        if leaf_pages_count > 0 {
            // Emits the first record of this leaf as a separator key to the directory
            dir_writer.bulk_insert(&first, 0, current_leaf_page as i32);
        }

        leaf_writer.write_block(writer, &leaf_records, bitset, next_leaf)?;
        leaf_pages_count += 1;
        if has_more {
            current_leaf_page += 1;
        }
    }

    let dir_offset = first_leaf_page + leaf_pages_count;
    let (root_page_number, dir_pages_count) =
        dir_writer.finish(writer, dir_offset, first_leaf_page)?;

    Ok(BulkLoadResult {
        root_page_number,
        leaf_pages_count,
        dir_pages_count,
        total_pages: leaf_pages_count + dir_pages_count,
    })
}

/// Bottom-up B+Tree bulk loader that allocates real (potentially non-contiguous) pages through
/// [`BufferManager`], preserving full ACID transaction/rollback semantics while building a
/// 100%-dense, split-free, prefix-compressed B+Tree from pre-sorted `records`.
///
/// Duplicate adjacent records are skipped automatically so callers do not need a separate dedup pass.
pub fn bulk_load_into_buffer_manager<const N: usize, I>(
    buffer_manager: &Arc<BufferManager>,
    graph_id: u32,
    records: I,
) -> Result<(PageId, BulkLoadResult)>
where
    I: IntoIterator<Item = Record<N>>,
{
    let mut iter = records.into_iter();
    let mut peeked = iter.next();

    if peeked.is_none() {
        let root_page = buffer_manager.allocate_page(graph_id)?;
        let root_page_num = root_page.page_number();
        let leaf_page = buffer_manager.allocate_page(graph_id)?;
        let leaf_page_num = leaf_page.page_number();

        {
            let mut data = root_page.write();
            data.fill(0);
            BPlusTreeDir::<N>::set_node_key_count(&mut *data, 0);
            BPlusTreeDir::<N>::set_node_child(&mut *data, 0, leaf_page_num as i32);
        }
        {
            let mut data = leaf_page.write();
            data.fill(0);
            let bitset = BitSet::<N>::all_set();
            bitset.to_bytes(&mut data[8..8 + BitSet::<N>::BYTES]);
        }

        return Ok((
            PageId::new(graph_id, root_page_num),
            BulkLoadResult {
                root_page_number: root_page_num,
                leaf_pages_count: 1,
                dir_pages_count: 1,
                total_pages: 2,
            },
        ));
    }

    let mut dir_writer = BptDirWriter::<N>::new();
    let mut leaf_records: Vec<Record<N>> = Vec::new();
    let mut first_leaf_page_num: Option<u32> = None;
    let mut prev_leaf_guard: Option<PageGuard> = None;
    let mut leaf_pages_count = 0u32;
    let mut last_emitted: Option<Record<N>> = None;

    while let Some(first) = peeked.take() {
        if last_emitted == Some(first) {
            peeked = iter.next();
            continue;
        }
        last_emitted = Some(first);
        peeked = iter.next();

        leaf_records.clear();
        leaf_records.push(first);
        let mut bitset = BitSet::<N>::all_set();

        while let Some(next_rec) = peeked {
            if last_emitted == Some(next_rec) {
                peeked = iter.next();
                continue;
            }
            let mut test_bitset = bitset;
            for i in 0..N {
                if test_bitset.get(i) && next_rec[i] != first[i] {
                    test_bitset.set(i, false);
                }
            }
            let size = BPlusTreeLeaf::<N>::get_page_size(test_bitset, leaf_records.len() + 1);
            if size > PAGE_SIZE {
                break;
            }
            bitset = test_bitset;
            last_emitted = Some(next_rec);
            leaf_records.push(next_rec);
            peeked = iter.next();
        }

        let leaf_guard = buffer_manager.allocate_page(graph_id)?;
        let leaf_page_num = leaf_guard.page_number();

        if let Some(prev) = prev_leaf_guard.take() {
            let mut prev_data = prev.write();
            prev_data[4..8].copy_from_slice(&leaf_page_num.to_le_bytes());
        }

        if first_leaf_page_num.is_none() {
            first_leaf_page_num = Some(leaf_page_num);
        } else {
            dir_writer.bulk_insert(&first, 0, leaf_page_num as i32);
        }

        {
            let mut leaf_data = leaf_guard.write();
            BptLeafWriter::<N>::write_block_to_slice(&mut *leaf_data, &leaf_records, bitset, 0);
        }

        prev_leaf_guard = Some(leaf_guard);
        leaf_pages_count += 1;
    }

    drop(prev_leaf_guard);

    let first_leaf = first_leaf_page_num.unwrap();
    let (root_page_number, dir_pages_count) =
        dir_writer.finish_into_buffer_manager(buffer_manager, graph_id, first_leaf)?;

    Ok((
        PageId::new(graph_id, root_page_number),
        BulkLoadResult {
            root_page_number,
            leaf_pages_count,
            dir_pages_count,
            total_pages: leaf_pages_count + dir_pages_count,
        },
    ))
}
