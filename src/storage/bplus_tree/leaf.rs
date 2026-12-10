use std::sync::Arc;

use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::bitset::BitSet;
use crate::storage::bplus_tree::record::Record;
use crate::storage::bplus_tree::split::BPlusTreeSplit;
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PAGE_SIZE, PageGuard, PageId};

/// SearchLeafResult bundles the leaf node and the position of the search key.
pub struct SearchLeafResult<const N: usize> {
    pub leaf: BPlusTreeLeaf<N>,
    pub result_index: usize,
}

/// Represents a B+Tree leaf node stored in a 4096-byte page.
///
/// Page layout:
/// - [0..4]: `value_count: u32` (little-endian)
/// - [4..8]: `next_leaf: u32` (little-endian, page number of next leaf, 0 if none)
/// - [8..8+bitset_bytes]: `redundant_bitset: BitSet<N>`
/// - [redundant_bytes]: `redundant_count = bitset.count_ones()` bytes
/// - [records]: `value_count * (N - redundant_count)` bytes
pub struct BPlusTreeLeaf<const N: usize> {
    pub(crate) page: PageGuard,
    pub(crate) value_count: u32,
    pub(crate) next_leaf: u32,
    pub(crate) redundant_bitset: BitSet<N>,
    pub(crate) redundant_count: usize,
}

impl<const N: usize> BPlusTreeLeaf<N> {
    pub fn new(page: PageGuard) -> Self {
        let (value_count, next_leaf, redundant_bitset, redundant_count) = {
            let data = page.read();
            let vc = u32::from_le_bytes(data[0..4].try_into().unwrap());
            let nl = u32::from_le_bytes(data[4..8].try_into().unwrap());
            let bs = BitSet::<N>::from_bytes(&data[8..8 + BitSet::<N>::BYTES]);
            let rc = bs.count_ones();
            (vc, nl, bs, rc)
        };

        Self {
            page,
            value_count,
            next_leaf,
            redundant_bitset,
            redundant_count,
        }
    }

    pub fn page_id(&self) -> PageId {
        self.page.page_id()
    }

    pub fn value_count(&self) -> u32 {
        self.value_count
    }

    pub fn next_leaf(&self) -> u32 {
        self.next_leaf
    }

    pub fn has_next(&self) -> bool {
        self.next_leaf != 0
    }

    pub fn get_page_size(bitset: BitSet<N>, n_records: usize) -> usize {
        8 + BitSet::<N>::BYTES + bitset.count_ones() + n_records * (N - bitset.count_ones())
    }

    /// Sets the redundant bytes in `out` from the page data.
    pub fn set_redundant_record(&self, data: &[u8], out: &mut Record<N>) {
        let redundant_bytes =
            &data[8 + BitSet::<N>::BYTES..8 + BitSet::<N>::BYTES + self.redundant_count];
        let mut red_idx = 0;
        for i in 0..N {
            if self.redundant_bitset.get(i) {
                out[i] = redundant_bytes[red_idx];
                red_idx += 1;
            }
        }
    }

    /// Updates `out` with the non-redundant (unique) bytes for the record at `pos`.
    pub fn update_record(&self, data: &[u8], pos: usize, out: &mut Record<N>) {
        let unique_size = N - self.redundant_count;
        let records_offset = 8 + BitSet::<N>::BYTES + self.redundant_count;
        let rec_start = records_offset + pos * unique_size;
        let mut uniq_idx = 0;
        for i in 0..N {
            if !self.redundant_bitset.get(i) {
                out[i] = data[rec_start + uniq_idx];
                uniq_idx += 1;
            }
        }
    }

    /// Decodes and returns the full Record<N> at `pos`.
    pub fn get_record(&self, data: &[u8], pos: usize) -> Record<N> {
        let mut out = Record::zero();
        self.set_redundant_record(data, &mut out);
        self.update_record(data, pos, &mut out);
        out
    }

    /// Checks if the record at `pos` equals `record`.
    pub fn equal_record(&self, data: &[u8], record: &Record<N>, pos: usize) -> bool {
        let unique_size = N - self.redundant_count;
        let redundant_bytes =
            &data[8 + BitSet::<N>::BYTES..8 + BitSet::<N>::BYTES + self.redundant_count];
        let records_offset = 8 + BitSet::<N>::BYTES + self.redundant_count;
        let rec_start = records_offset + pos * unique_size;

        let mut red_idx = 0;
        let mut uniq_idx = 0;
        for i in 0..N {
            if self.redundant_bitset.get(i) {
                if redundant_bytes[red_idx] != record[i] {
                    return false;
                }
                red_idx += 1;
            } else {
                if data[rec_start + uniq_idx] != record[i] {
                    return false;
                }
                uniq_idx += 1;
            }
        }
        true
    }

    /// Binary search for the first record that is >= `record`.
    /// Returns an index in `0..=value_count`. If all records are < `record`, returns `value_count`.
    pub fn search_index(&self, data: &[u8], record: &Record<N>) -> usize {
        if self.value_count == 0 {
            return 0;
        }

        let mut from: isize = 0;
        let mut to: isize = (self.value_count as isize) - 1;
        let mut search_record = Record::zero();
        self.set_redundant_record(data, &mut search_record);

        while from < to {
            let middle = (from + to) / 2;
            self.update_record(data, middle as usize, &mut search_record);

            if *record < search_record {
                to = middle - 1;
            } else if *record > search_record {
                from = middle + 1;
            } else {
                return middle as usize;
            }
        }

        self.update_record(data, from as usize, &mut search_record);
        if *record < search_record {
            from as usize
        } else if *record > search_record {
            (from + 1) as usize
        } else {
            from as usize
        }
    }

    /// Galloping (exponential) search starting at `start_pos` for the first record `>= record`.
    ///
    /// Runs in `O(log d)` where `d = result - start_pos`, making sequential and clustered
    /// Leapfrog `seek()` calls touch only 1–2 records instead of binary-searching the entire leaf.
    ///
    /// Caller must ensure `scratch` already has `self.set_redundant_record(data, scratch)` applied.
    pub fn gallop_index(
        &self,
        data: &[u8],
        start_pos: usize,
        record: &Record<N>,
        scratch: &mut Record<N>,
    ) -> usize {
        let n = self.value_count as usize;
        if start_pos >= n {
            return n;
        }

        self.update_record(data, start_pos, scratch);
        if *record <= *scratch {
            return start_pos;
        }

        let last = n - 1;
        if start_pos == last {
            return n;
        }

        // Exponentially expand bracket [lo, hi] while rec[lo] < record
        let mut lo = start_pos;
        let mut step = 1usize;
        let mut hi = (start_pos + step).min(last);

        loop {
            self.update_record(data, hi, scratch);
            if *record <= *scratch {
                break;
            }
            if hi == last {
                return n;
            }
            lo = hi;
            step <<= 1;
            hi = start_pos.saturating_add(step).min(last);
        }

        // Binary search in (lo, hi] for the first record >= record
        let mut left = lo + 1;
        let mut right = hi;
        while left < right {
            let mid = left + (right - left) / 2;
            self.update_record(data, mid, scratch);
            if *scratch < *record {
                left = mid + 1;
            } else {
                right = mid;
            }
        }
        left
    }

    /// Deletes a record from the leaf. Returns true if found and deleted, false otherwise.
    pub fn delete_record(&mut self, record: &Record<N>) -> bool {
        if self.value_count == 0 {
            return false;
        }

        let mut data = self.page.write();
        let index = self.search_index(&*data, record);

        if index < self.value_count as usize && self.equal_record(&*data, record, index) {
            let unique_size = N - self.redundant_count;
            let records_offset = 8 + BitSet::<N>::BYTES + self.redundant_count;
            self.value_count -= 1;

            for i in index..self.value_count as usize {
                let dest = records_offset + i * unique_size;
                let src = records_offset + (i + 1) * unique_size;
                data.copy_within(src..src + unique_size, dest);
            }

            data[0..4].copy_from_slice(&self.value_count.to_le_bytes());
            true
        } else {
            false
        }
    }

    /// Inserts a record into this leaf.
    /// Returns `Ok(Some(split))` if the leaf split, `Ok(None)` if inserted without split,
    /// or `Err(DatabaseError::DuplicateRecord)` if already present.
    pub fn insert(
        &mut self,
        buffer_manager: &Arc<BufferManager>,
        record: &Record<N>,
    ) -> Result<Option<BPlusTreeSplit<N>>> {
        let mut data = self.page.write();

        // Case 0: Empty leaf
        if self.value_count == 0 {
            self.redundant_bitset = BitSet::all_set();
            self.redundant_count = N;
            self.value_count = 1;

            data[0..4].copy_from_slice(&self.value_count.to_le_bytes());
            data[4..8].copy_from_slice(&self.next_leaf.to_le_bytes());
            self.redundant_bitset
                .to_bytes(&mut data[8..8 + BitSet::<N>::BYTES]);
            data[8 + BitSet::<N>::BYTES..8 + BitSet::<N>::BYTES + N]
                .copy_from_slice(record.as_bytes());

            return Ok(None);
        }

        let index = self.search_index(&*data, record);
        if index < self.value_count as usize && self.equal_record(&*data, record, index) {
            return Err(DatabaseError::DuplicateRecord);
        }

        let first_record = self.get_record(&*data, 0);
        let mut new_bitset = self.redundant_bitset;
        for i in 0..N {
            if record[i] != first_record[i] {
                new_bitset.set(i, false);
            }
        }

        let needed_size = Self::get_page_size(new_bitset, self.value_count as usize + 1);

        // Case 1: Fits without splitting
        if needed_size <= PAGE_SIZE {
            if new_bitset == self.redundant_bitset {
                let unique_size = N - self.redundant_count;
                let records_offset = 8 + BitSet::<N>::BYTES + self.redundant_count;

                for i in (index..self.value_count as usize).rev() {
                    let dest = records_offset + (i + 1) * unique_size;
                    let src = records_offset + i * unique_size;
                    data.copy_within(src..src + unique_size, dest);
                }

                let slot = records_offset + index * unique_size;
                let mut uniq_idx = 0;
                for i in 0..N {
                    if !self.redundant_bitset.get(i) {
                        data[slot + uniq_idx] = record[i];
                        uniq_idx += 1;
                    }
                }

                self.value_count += 1;
                data[0..4].copy_from_slice(&self.value_count.to_le_bytes());
            } else {
                // Re-compress existing records under new_bitset
                let mut existing = Vec::with_capacity(self.value_count as usize + 1);
                for i in 0..self.value_count as usize {
                    existing.push(self.get_record(&*data, i));
                }
                existing.insert(index, *record);

                self.redundant_bitset = new_bitset;
                self.redundant_count = new_bitset.count_ones();
                self.value_count = existing.len() as u32;

                Self::write_leaf_data(&mut *data, &existing, self.redundant_bitset, self.next_leaf);
            }

            return Ok(None);
        }

        // Case 2: Split is required
        let mut all_records = Vec::with_capacity(self.value_count as usize + 1);
        for i in 0..self.value_count as usize {
            all_records.push(self.get_record(&*data, i));
        }
        all_records.insert(index, *record);
        let total = all_records.len();

        // Calculate left partition limit
        let left_reference = all_records[0];
        let mut left_bitset = BitSet::all_set();
        let mut n_records_left = 0;
        let mut bitset_tmp = BitSet::all_set();

        for (i, curr) in all_records.iter().enumerate() {
            for j in 0..N {
                if left_bitset.get(j) && curr[j] != left_reference[j] {
                    bitset_tmp.set(j, false);
                }
            }
            if Self::get_page_size(bitset_tmp, i + 1) > PAGE_SIZE {
                n_records_left = i;
                break;
            }
            left_bitset = bitset_tmp;
        }

        // Calculate right partition limit
        let right_reference = all_records[total - 1];
        let mut right_bitset = BitSet::all_set();
        let mut n_records_right = 0;
        bitset_tmp = BitSet::all_set();

        for i in 0..total {
            let curr = &all_records[total - 1 - i];
            for j in 0..N {
                if right_bitset.get(j) && curr[j] != right_reference[j] {
                    bitset_tmp.set(j, false);
                }
            }
            if Self::get_page_size(bitset_tmp, i + 1) > PAGE_SIZE {
                n_records_right = i;
                break;
            }
            right_bitset = bitset_tmp;
        }

        // Subcase 2A: Single split
        if n_records_left + n_records_right >= total {
            let right_page = buffer_manager.allocate_page(self.page.graph_id())?;
            let right_page_num = right_page.page_number();

            if n_records_left + n_records_right > total {
                n_records_left = (total - n_records_right + n_records_left) / 2;
                left_bitset = Self::compute_bitset(&all_records[0..n_records_left]);
                right_bitset = Self::compute_bitset(&all_records[n_records_left..total]);
            }

            let old_next_leaf = self.next_leaf;
            self.next_leaf = right_page_num;
            data[4..8].copy_from_slice(&self.next_leaf.to_le_bytes());

            // Write right leaf
            {
                let mut right_data = right_page.write();
                Self::write_leaf_data(
                    &mut *right_data,
                    &all_records[n_records_left..total],
                    right_bitset,
                    old_next_leaf,
                );
            }

            // Write this (left) leaf
            self.redundant_bitset = left_bitset;
            self.redundant_count = left_bitset.count_ones();
            self.value_count = n_records_left as u32;
            Self::write_leaf_data(
                &mut *data,
                &all_records[0..n_records_left],
                left_bitset,
                self.next_leaf,
            );

            let first_right = all_records[n_records_left];
            Ok(Some(BPlusTreeSplit::single(
                first_right,
                right_page_num as i32,
            )))
        } else {
            // Subcase 2B: Double split
            let middle_page = buffer_manager.allocate_page(self.page.graph_id())?;
            let middle_page_num = middle_page.page_number();

            let right_page = buffer_manager.allocate_page(self.page.graph_id())?;
            let right_page_num = right_page.page_number();

            let old_next_leaf = self.next_leaf;
            self.next_leaf = middle_page_num;
            data[4..8].copy_from_slice(&self.next_leaf.to_le_bytes());

            let n_records_middle = total - (n_records_left + n_records_right);
            let middle_records = &all_records[n_records_left..n_records_left + n_records_middle];
            let middle_bitset = Self::compute_bitset(middle_records);

            // Write right leaf
            {
                let mut right_data = right_page.write();
                Self::write_leaf_data(
                    &mut *right_data,
                    &all_records[n_records_left + n_records_middle..total],
                    right_bitset,
                    old_next_leaf,
                );
            }

            // Write middle leaf
            {
                let mut middle_data = middle_page.write();
                Self::write_leaf_data(
                    &mut *middle_data,
                    middle_records,
                    middle_bitset,
                    right_page_num,
                );
            }

            // Write left leaf
            self.redundant_bitset = left_bitset;
            self.redundant_count = left_bitset.count_ones();
            self.value_count = n_records_left as u32;
            Self::write_leaf_data(
                &mut *data,
                &all_records[0..n_records_left],
                left_bitset,
                self.next_leaf,
            );

            let first_middle = middle_records[0];
            let first_right = all_records[n_records_left + n_records_middle];

            Ok(Some(BPlusTreeSplit::double(
                first_middle,
                middle_page_num as i32,
                first_right,
                right_page_num as i32,
            )))
        }
    }

    /// Advances this leaf to the next leaf in the linked leaf chain.
    pub fn update_to_next_leaf(&mut self, buffer_manager: &Arc<BufferManager>) -> Result<()> {
        let next_page_id = PageId::new(self.page.graph_id(), self.next_leaf);
        self.page = buffer_manager.get_page(next_page_id)?;

        let data = self.page.read();
        self.value_count = u32::from_le_bytes(data[0..4].try_into().unwrap());
        self.next_leaf = u32::from_le_bytes(data[4..8].try_into().unwrap());
        self.redundant_bitset = BitSet::<N>::from_bytes(&data[8..8 + BitSet::<N>::BYTES]);
        self.redundant_count = self.redundant_bitset.count_ones();

        Ok(())
    }

    /// Validates internal consistency of this leaf node (strictly sorted keys, valid counts).
    pub fn check(&self) -> Result<()> {
        let data = self.page.read();
        if self.value_count == 0 {
            return Ok(());
        }

        let mut x = self.get_record(&*data, 0);
        for k in 1..self.value_count as usize {
            let y = self.get_record(&*data, k);
            if y <= x {
                return Err(DatabaseError::TreeIntegrity(format!(
                    "Leaf page {}: bad record order at index {}: {:?} <= {:?}",
                    self.page.page_number(),
                    k,
                    y,
                    x
                )));
            }
            x = y;
        }
        Ok(())
    }

    pub fn check_range(&self, r: &Record<N>) -> bool {
        if self.value_count == 0 {
            return false;
        }
        let data = self.page.read();
        let min = self.get_record(&*data, 0);
        let max = self.get_record(&*data, self.value_count as usize - 1);
        min <= *r && *r <= max
    }

    fn compute_bitset(records: &[Record<N>]) -> BitSet<N> {
        let mut bitset = BitSet::all_set();
        if records.is_empty() {
            return bitset;
        }
        let ref_rec = records[0];
        for rec in &records[1..] {
            for j in 0..N {
                if bitset.get(j) && rec[j] != ref_rec[j] {
                    bitset.set(j, false);
                }
            }
        }
        bitset
    }

    fn write_leaf_data(data: &mut [u8], records: &[Record<N>], bitset: BitSet<N>, next_leaf: u32) {
        let value_count = records.len() as u32;
        data[0..4].copy_from_slice(&value_count.to_le_bytes());
        data[4..8].copy_from_slice(&next_leaf.to_le_bytes());
        bitset.to_bytes(&mut data[8..8 + BitSet::<N>::BYTES]);

        let redundant_count = bitset.count_ones();
        let redundant_offset = 8 + BitSet::<N>::BYTES;

        if !records.is_empty() {
            let ref_rec = records[0];
            let mut red_idx = 0;
            for j in 0..N {
                if bitset.get(j) {
                    data[redundant_offset + red_idx] = ref_rec[j];
                    red_idx += 1;
                }
            }

            let records_offset = redundant_offset + redundant_count;
            let unique_size = N - redundant_count;
            for (i, rec) in records.iter().enumerate() {
                let mut uniq_idx = 0;
                let slot = records_offset + i * unique_size;
                for j in 0..N {
                    if !bitset.get(j) {
                        data[slot + uniq_idx] = rec[j];
                        uniq_idx += 1;
                    }
                }
            }
        }
    }
}
