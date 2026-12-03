use std::io::Write;

use crate::error::Result;
use crate::storage::bplus_tree::bitset::BitSet;
use crate::storage::bplus_tree::dir::BPlusTreeDir;
use crate::storage::bplus_tree::leaf::BPlusTreeLeaf;
use crate::storage::bplus_tree::record::Record;
use crate::storage::page::PAGE_SIZE;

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

    /// Writes a single compressed leaf block to `writer`.
    pub fn write_block<W: Write>(
        &mut self,
        writer: &mut W,
        records: &[Record<N>],
        bitset: BitSet<N>,
        next_leaf: u32,
    ) -> Result<()> {
        assert!(
            !records.is_empty(),
            "Cannot write empty block via write_block"
        );
        self.buffer.fill(0);

        let n_records = records.len() as u32;
        self.buffer[0..4].copy_from_slice(&n_records.to_le_bytes());
        self.buffer[4..8].copy_from_slice(&next_leaf.to_le_bytes());

        bitset.to_bytes(&mut self.buffer[8..8 + BitSet::<N>::BYTES]);

        let first_record = &records[0];
        let mut pos = 8 + BitSet::<N>::BYTES;

        // Write redundant bytes
        for i in 0..N {
            if bitset.get(i) {
                self.buffer[pos] = first_record[i];
                pos += 1;
            }
        }

        // Write non-redundant bytes of each record
        for record in records {
            for j in 0..N {
                if !bitset.get(j) {
                    self.buffer[pos] = record[j];
                    pos += 1;
                }
            }
        }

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

    let mut leaf_records: Vec<Record<N>> = Vec::new();
    let mut bitset;
    let mut current_leaf_page = first_leaf_page;
    let mut leaf_pages_count = 0u32;

    while let Some(first) = peeked.take() {
        peeked = match iter.next() {
            Some(res) => Some(res?),
            None => None,
        };

        leaf_records.clear();
        stat_processor.process_tuple(&first);
        leaf_records.push(first);
        bitset = BitSet::<N>::all_set();

        // Greedily accumulate records that fit in this leaf page
        while let Some(next_rec) = peeked {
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
            stat_processor.process_tuple(&next_rec);
            leaf_records.push(next_rec);
            peeked = match iter.next() {
                Some(res) => Some(res?),
                None => None,
            };
        }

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
