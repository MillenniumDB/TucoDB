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

/// Leaf header & search outcome decoded under a single `page.read()` lock.
pub(crate) struct DecodedLeafHeader<const N: usize> {
    pub value_count: u32,
    pub next_leaf: u32,
    pub redundant_bitset: BitSet<N>,
    pub redundant_count: usize,
    pub unique_positions: [u8; N],
}

/// Extended search result bundling the leaf's direct parent directory page and the exclusive
/// upper-bound separator key for that parent directory's subtree (if any).
pub struct SearchLeafWithParent<const N: usize> {
    pub leaf: BPlusTreeLeaf<N>,
    pub result_index: usize,
    pub current_record: Record<N>,
    pub last_record: Record<N>,
    pub parent_dir: PageGuard,
    pub parent_upper_bound: Option<Record<N>>,
}

/// Represents a B+Tree leaf node stored in a 4096-byte page.
///
/// Page layout:
/// - [0..4]: `value_count: u32` (little-endian)
/// - [4..8]: `next_leaf: u32` (little-endian, page number of next leaf, 0 if none)
/// - [8..8+bitset_bytes]: `redundant_bitset: BitSet<N>`
/// - `[redundant_bytes]`: `redundant_count = bitset.count_ones()` bytes
/// - `[records]`: `value_count * (N - redundant_count)` bytes
#[derive(Clone)]
pub struct BPlusTreeLeaf<const N: usize> {
    pub(crate) page: PageGuard,
    pub(crate) value_count: u32,
    pub(crate) next_leaf: u32,
    pub(crate) redundant_bitset: BitSet<N>,
    pub(crate) redundant_count: usize,
    pub(crate) unique_positions: [u8; N],
}

impl<const N: usize> BPlusTreeLeaf<N> {
    #[inline]
    fn compute_unique_positions(bitset: BitSet<N>) -> [u8; N] {
        let mut pos = [0u8; N];
        let mut idx = 0;
        for i in 0..N {
            if !bitset.get(i) {
                pos[idx] = i as u8;
                idx += 1;
            }
        }
        pos
    }

    #[inline]
    pub(crate) fn from_header(page: PageGuard, h: DecodedLeafHeader<N>) -> Self {
        Self {
            page,
            value_count: h.value_count,
            next_leaf: h.next_leaf,
            redundant_bitset: h.redundant_bitset,
            redundant_count: h.redundant_count,
            unique_positions: h.unique_positions,
        }
    }

    /// Loads `child_page`, decodes its header + redundant bytes in a single pass, computes
    /// `(current_record, base_record, last_record)`, and binary-searches for `target` — all under one `RwLock::read`.
    pub(crate) fn load_and_search_with_base(
        child_page: PageGuard,
        target: &Record<N>,
    ) -> (Self, usize, Record<N>, Record<N>, Record<N>) {
        let (header, result_index, current_record, base_record, last_record) = {
            let data = child_page.read();
            let value_count = u32::from_le_bytes(data[0..4].try_into().unwrap());
            let next_leaf = u32::from_le_bytes(data[4..8].try_into().unwrap());
            let redundant_bitset = BitSet::<N>::from_bytes(&data[8..8 + BitSet::<N>::BYTES]);
            let redundant_count = redundant_bitset.count_ones();

            // Single pass: build `unique_positions` and `base` (redundant bytes) simultaneously
            let redundant_bytes =
                &data[8 + BitSet::<N>::BYTES..8 + BitSet::<N>::BYTES + redundant_count];
            let mut unique_positions = [0u8; N];
            let mut base = Record::zero();
            let mut red_idx = 0usize;
            let mut uniq_idx = 0usize;
            let raw_bits = redundant_bitset.raw_bits();
            for i in 0..N {
                if (raw_bits & (1u64 << i)) != 0 {
                    base[i] = redundant_bytes[red_idx];
                    red_idx += 1;
                } else {
                    unique_positions[uniq_idx] = i as u8;
                    uniq_idx += 1;
                }
            }
            let h = DecodedLeafHeader {
                value_count,
                next_leaf,
                redundant_bitset,
                redundant_count,
                unique_positions,
            };

            let unique_size = N - redundant_count;
            let records_offset = 8 + BitSet::<N>::BYTES + redundant_count;
            let vc = value_count as usize;
            let mut last = base;
            let mut cur = base;

            let idx = if vc == 0 {
                0
            } else {
                // Decode last_record
                let last_start = records_offset + (vc - 1) * unique_size;
                let last_src = &data[last_start..last_start + unique_size];
                for (u, &bp) in unique_positions[..unique_size].iter().enumerate() {
                    last[bp as usize] = last_src[u];
                }

                Self::binary_search_with_base(
                    &*data,
                    vc,
                    records_offset,
                    raw_bits,
                    unique_size,
                    &unique_positions,
                    &base,
                    target,
                    &mut cur,
                )
            };
            (h, idx, cur, base, last)
        };

        (
            Self::from_header(child_page, header),
            result_index,
            current_record,
            base_record,
            last_record,
        )
    }

    /// Loads `child_page`, decodes its header + redundant bytes in a single pass, and extracts
    /// `(first_record, base_record, last_record)` — all under one `RwLock::read`.
    pub(crate) fn load_first_with_base(
        child_page: PageGuard,
    ) -> (Self, Record<N>, Record<N>, Record<N>) {
        let (header, first_record, base_record, last_record) = {
            let data = child_page.read();
            let value_count = u32::from_le_bytes(data[0..4].try_into().unwrap());
            let next_leaf = u32::from_le_bytes(data[4..8].try_into().unwrap());
            let redundant_bitset = BitSet::<N>::from_bytes(&data[8..8 + BitSet::<N>::BYTES]);
            let redundant_count = redundant_bitset.count_ones();

            let redundant_bytes =
                &data[8 + BitSet::<N>::BYTES..8 + BitSet::<N>::BYTES + redundant_count];
            let mut unique_positions = [0u8; N];
            let mut base = Record::zero();
            let mut red_idx = 0usize;
            let mut uniq_idx = 0usize;
            let raw_bits = redundant_bitset.raw_bits();
            for i in 0..N {
                if (raw_bits & (1u64 << i)) != 0 {
                    base[i] = redundant_bytes[red_idx];
                    red_idx += 1;
                } else {
                    unique_positions[uniq_idx] = i as u8;
                    uniq_idx += 1;
                }
            }
            let h = DecodedLeafHeader {
                value_count,
                next_leaf,
                redundant_bitset,
                redundant_count,
                unique_positions,
            };

            let unique_size = N - redundant_count;
            let records_offset = 8 + BitSet::<N>::BYTES + redundant_count;
            let vc = value_count as usize;
            let mut first = base;
            let mut last = base;
            if vc > 0 {
                let first_src = &data[records_offset..records_offset + unique_size];
                for (u, &bp) in unique_positions[..unique_size].iter().enumerate() {
                    first[bp as usize] = first_src[u];
                }
                let last_start = records_offset + (vc - 1) * unique_size;
                let last_src = &data[last_start..last_start + unique_size];
                for (u, &bp) in unique_positions[..unique_size].iter().enumerate() {
                    last[bp as usize] = last_src[u];
                }
            }
            (h, first, base, last)
        };
        (
            Self::from_header(child_page, header),
            first_record,
            base_record,
            last_record,
        )
    }

    /// Loads `child_page`, decodes its header + redundant bytes in a single pass, computes
    /// `(current_record, last_record)`, and binary-searches for `target` — all under one `RwLock::read`.
    pub(crate) fn load_and_search(
        child_page: PageGuard,
        target: &Record<N>,
    ) -> (Self, usize, Record<N>, Record<N>) {
        let (leaf, idx, cur, _base, last) = Self::load_and_search_with_base(child_page, target);
        (leaf, idx, cur, last)
    }

    /// Binary-searches an already-decoded leaf using its cached `base_record` (zero header decode).
    #[inline]
    pub(crate) fn search_decoded(
        &self,
        data: &[u8],
        base_record: Record<N>,
        target: &Record<N>,
    ) -> (usize, Record<N>) {
        let vc = self.value_count as usize;
        let mut cur = base_record;
        if vc == 0 {
            return (0, cur);
        }
        let unique_size = N - self.redundant_count;
        let records_offset = 8 + BitSet::<N>::BYTES + self.redundant_count;
        let idx = Self::binary_search_with_base(
            data,
            vc,
            records_offset,
            self.redundant_bitset.raw_bits(),
            unique_size,
            &self.unique_positions,
            &base_record,
            target,
            &mut cur,
        );
        (idx, cur)
    }

    /// Precomputes the compressed search key `(target_unique, cmp_len, tie_ord)` for comparing
    /// `target` directly against raw packed unique-byte slices in a leaf without reconstructing
    /// full `Record<N>`s on every binary-search or gallop probe.
    ///
    /// Proof: Let `r_diff` be the smallest redundant byte index where `target[i] != base[i]`
    /// (or `N` if all redundant bytes match). Then for every record `rec` on this leaf:
    /// `target.cmp(rec) == target_unique[..cmp_len].cmp(&src[..cmp_len]).then(tie_ord)`,
    /// where `cmp_len` counts unique positions `< r_diff` and `tie_ord` is `Equal` if `r_diff == N`
    /// or `target[r_diff].cmp(&base[r_diff])` otherwise.
    #[inline]
    fn prepare_compressed_key(
        redundant_bits: u64,
        unique_size: usize,
        unique_positions: &[u8; N],
        base: &Record<N>,
        target: &Record<N>,
    ) -> ([u8; N], usize, std::cmp::Ordering) {
        let mut r_diff = N;
        let mut tie_ord = std::cmp::Ordering::Equal;
        let mut mask = redundant_bits;
        let t_bytes = target.as_bytes();
        let b_bytes = base.as_bytes();
        while mask != 0 {
            let i = mask.trailing_zeros() as usize;
            if t_bytes[i] != b_bytes[i] {
                r_diff = i;
                tie_ord = t_bytes[i].cmp(&b_bytes[i]);
                break;
            }
            mask &= mask - 1;
        }

        let mut target_unique = [0u8; N];
        let mut cmp_len = 0usize;
        for &bp in &unique_positions[..unique_size] {
            let bp = bp as usize;
            if bp >= r_diff {
                break;
            }
            target_unique[cmp_len] = t_bytes[bp];
            cmp_len += 1;
        }
        (target_unique, cmp_len, tie_ord)
    }

    #[inline]
    fn pack_be_u64(bytes: &[u8], len: usize) -> u64 {
        let mut v = 0u64;
        for &b in &bytes[..len] {
            v = (v << 8) | (b as u64);
        }
        v
    }

    #[inline]
    fn pack_be_u128(bytes: &[u8], len: usize) -> u128 {
        let mut v = 0u128;
        for &b in &bytes[..len] {
            v = (v << 8) | (b as u128);
        }
        v
    }

    /// Branchless lower-bound search in `start..end` (`end > start`) using `u64` register comparisons.
    #[inline]
    fn branchless_lb_u64(
        data: &[u8],
        records_offset: usize,
        unique_size: usize,
        start: usize,
        end: usize,
        shift: u32,
        thresh: u64,
    ) -> usize {
        let mut base = start;
        let mut size = end - start;
        while size > 1 {
            let half = size >> 1;
            let mid = base + half;
            let off = records_offset + mid * unique_size;
            let v = u64::from_be_bytes(data[off..off + 8].try_into().unwrap()) >> shift;
            base = if v < thresh { mid } else { base };
            size -= half;
        }
        let off = records_offset + base * unique_size;
        let v = u64::from_be_bytes(data[off..off + 8].try_into().unwrap()) >> shift;
        base + usize::from(v < thresh)
    }

    /// Branchless lower-bound search in `start..end` (`end > start`) using `u128` register comparisons.
    #[inline]
    fn branchless_lb_u128(
        data: &[u8],
        records_offset: usize,
        unique_size: usize,
        start: usize,
        end: usize,
        shift: u32,
        thresh: u128,
    ) -> usize {
        let mut base = start;
        let mut size = end - start;
        while size > 1 {
            let half = size >> 1;
            let mid = base + half;
            let off = records_offset + mid * unique_size;
            let v = u128::from_be_bytes(data[off..off + 16].try_into().unwrap()) >> shift;
            base = if v < thresh { mid } else { base };
            size -= half;
        }
        let off = records_offset + base * unique_size;
        let v = u128::from_be_bytes(data[off..off + 16].try_into().unwrap()) >> shift;
        base + usize::from(v < thresh)
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn binary_search_with_base(
        data: &[u8],
        vc: usize,
        records_offset: usize,
        redundant_bits: u64,
        unique_size: usize,
        unique_positions: &[u8; N],
        base: &Record<N>,
        target: &Record<N>,
        cur: &mut Record<N>,
    ) -> usize {
        let (target_unique, cmp_len, tie_ord) = Self::prepare_compressed_key(
            redundant_bits,
            unique_size,
            unique_positions,
            base,
            target,
        );

        // Short-circuit if leading redundant bytes already decided order (or 0 unique bytes)
        if cmp_len == 0 {
            return match tie_ord {
                std::cmp::Ordering::Less | std::cmp::Ordering::Equal => {
                    let src = &data[records_offset..records_offset + unique_size];
                    for (u, &bp) in unique_positions[..unique_size].iter().enumerate() {
                        cur[bp as usize] = src[u];
                    }
                    0
                }
                std::cmp::Ordering::Greater => vc,
            };
        }

        let last_off = records_offset + (vc - 1) * unique_size;
        let left = if cmp_len <= 8 && last_off + 8 <= data.len() {
            let shift = ((8 - cmp_len) * 8) as u32;
            let target_val = Self::pack_be_u64(&target_unique, cmp_len);
            let thresh = if tie_ord == std::cmp::Ordering::Greater {
                if target_val == (u64::MAX >> shift) {
                    return vc;
                }
                target_val + 1
            } else {
                target_val
            };
            Self::branchless_lb_u64(data, records_offset, unique_size, 0, vc, shift, thresh)
        } else if cmp_len <= 16 && last_off + 16 <= data.len() {
            let shift = ((16 - cmp_len) * 8) as u32;
            let target_val = Self::pack_be_u128(&target_unique, cmp_len);
            let thresh = if tie_ord == std::cmp::Ordering::Greater {
                if target_val == (u128::MAX >> shift) {
                    return vc;
                }
                target_val + 1
            } else {
                target_val
            };
            Self::branchless_lb_u128(data, records_offset, unique_size, 0, vc, shift, thresh)
        } else {
            let key_slice = &target_unique[..cmp_len];
            let mut b = 0usize;
            let mut size = vc;
            while size > 1 {
                let half = size >> 1;
                let mid = b + half;
                let rec_start = records_offset + mid * unique_size;
                let is_less = key_slice
                    .cmp(&data[rec_start..rec_start + cmp_len])
                    .then(tie_ord)
                    == std::cmp::Ordering::Greater;
                b = if is_less { mid } else { b };
                size -= half;
            }
            let rec_start = records_offset + b * unique_size;
            let is_less = key_slice
                .cmp(&data[rec_start..rec_start + cmp_len])
                .then(tie_ord)
                == std::cmp::Ordering::Greater;
            b + usize::from(is_less)
        };

        if left < vc {
            let rec_start = records_offset + left * unique_size;
            let src = &data[rec_start..rec_start + unique_size];
            for (u, &bp) in unique_positions[..unique_size].iter().enumerate() {
                cur[bp as usize] = src[u];
            }
        }
        left
    }

    pub fn new(page: PageGuard) -> Self {
        let (value_count, next_leaf, redundant_bitset, redundant_count) = {
            let data = page.read();
            let vc = u32::from_le_bytes(data[0..4].try_into().unwrap());
            let nl = u32::from_le_bytes(data[4..8].try_into().unwrap());
            let bs = BitSet::<N>::from_bytes(&data[8..8 + BitSet::<N>::BYTES]);
            let rc = bs.count_ones();
            (vc, nl, bs, rc)
        };
        let unique_positions = Self::compute_unique_positions(redundant_bitset);

        Self {
            page,
            value_count,
            next_leaf,
            redundant_bitset,
            redundant_count,
            unique_positions,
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
    #[inline]
    pub fn update_record(&self, data: &[u8], pos: usize, out: &mut Record<N>) {
        let unique_size = N - self.redundant_count;
        let rec_start = 8 + BitSet::<N>::BYTES + self.redundant_count + pos * unique_size;
        let src = &data[rec_start..rec_start + unique_size];
        for (uniq_idx, &byte_pos) in self.unique_positions[..unique_size].iter().enumerate() {
            out[byte_pos as usize] = src[uniq_idx];
        }
    }

    /// Decodes and returns the full `Record<N>` at `pos`.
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

            match record.cmp(&search_record) {
                std::cmp::Ordering::Less => to = middle - 1,
                std::cmp::Ordering::Greater => from = middle + 1,
                std::cmp::Ordering::Equal => return middle as usize,
            }
        }

        self.update_record(data, from as usize, &mut search_record);
        match record.cmp(&search_record) {
            std::cmp::Ordering::Greater => (from + 1) as usize,
            std::cmp::Ordering::Less | std::cmp::Ordering::Equal => from as usize,
        }
    }

    /// Galloping (exponential) + binary search for the first record `>= record` at index `>= start`,
    /// comparing compressed unique-byte slices directly (zero per-probe scatter decoding!) and
    /// decoding only the single winning record into `cur_buf` at the end.
    /// `cur_buf` MUST already contain this leaf's redundant bytes.
    #[inline]
    pub fn search_index_from_buf(
        &self,
        data: &[u8],
        start: usize,
        record: &Record<N>,
        cur_buf: &mut Record<N>,
    ) -> usize {
        let vc = self.value_count as usize;
        if start >= vc {
            return vc;
        }

        let unique_size = N - self.redundant_count;
        let records_offset = 8 + BitSet::<N>::BYTES + self.redundant_count;
        let (target_unique, cmp_len, tie_ord) = Self::prepare_compressed_key(
            self.redundant_bitset.raw_bits(),
            unique_size,
            &self.unique_positions,
            cur_buf,
            record,
        );

        if cmp_len == 0 {
            return match tie_ord {
                std::cmp::Ordering::Less | std::cmp::Ordering::Equal => {
                    self.update_record(data, start, cur_buf);
                    start
                }
                std::cmp::Ordering::Greater => vc,
            };
        }

        let last_off = records_offset + (vc - 1) * unique_size;
        if cmp_len <= 8 && last_off + 8 <= data.len() {
            let shift = ((8 - cmp_len) * 8) as u32;
            let target_val = Self::pack_be_u64(&target_unique, cmp_len);
            let thresh = if tie_ord == std::cmp::Ordering::Greater {
                if target_val == (u64::MAX >> shift) {
                    return vc;
                }
                target_val + 1
            } else {
                target_val
            };

            let start_off = records_offset + start * unique_size;
            let start_v =
                u64::from_be_bytes(data[start_off..start_off + 8].try_into().unwrap()) >> shift;
            if start_v >= thresh {
                self.update_record(data, start, cur_buf);
                return start;
            }

            let mut lo = start;
            let mut step = 1usize;
            let hi;
            loop {
                let probe = (lo + step).min(vc - 1);
                let off = records_offset + probe * unique_size;
                let v = u64::from_be_bytes(data[off..off + 8].try_into().unwrap()) >> shift;
                if v < thresh {
                    if probe == vc - 1 {
                        return vc;
                    }
                    lo = probe;
                    step <<= 1;
                } else {
                    hi = probe;
                    break;
                }
            }

            let left = if lo + 1 == hi {
                hi
            } else {
                Self::branchless_lb_u64(
                    data,
                    records_offset,
                    unique_size,
                    lo + 1,
                    hi,
                    shift,
                    thresh,
                )
            };
            self.update_record(data, left, cur_buf);
            return left;
        }

        if cmp_len <= 16 && last_off + 16 <= data.len() {
            let shift = ((16 - cmp_len) * 8) as u32;
            let target_val = Self::pack_be_u128(&target_unique, cmp_len);
            let thresh = if tie_ord == std::cmp::Ordering::Greater {
                if target_val == (u128::MAX >> shift) {
                    return vc;
                }
                target_val + 1
            } else {
                target_val
            };

            let start_off = records_offset + start * unique_size;
            let start_v =
                u128::from_be_bytes(data[start_off..start_off + 16].try_into().unwrap()) >> shift;
            if start_v >= thresh {
                self.update_record(data, start, cur_buf);
                return start;
            }

            let mut lo = start;
            let mut step = 1usize;
            let hi;
            loop {
                let probe = (lo + step).min(vc - 1);
                let off = records_offset + probe * unique_size;
                let v = u128::from_be_bytes(data[off..off + 16].try_into().unwrap()) >> shift;
                if v < thresh {
                    if probe == vc - 1 {
                        return vc;
                    }
                    lo = probe;
                    step <<= 1;
                } else {
                    hi = probe;
                    break;
                }
            }

            let left = if lo + 1 == hi {
                hi
            } else {
                Self::branchless_lb_u128(
                    data,
                    records_offset,
                    unique_size,
                    lo + 1,
                    hi,
                    shift,
                    thresh,
                )
            };
            self.update_record(data, left, cur_buf);
            return left;
        }

        let key_slice = &target_unique[..cmp_len];

        // Fast check at `start`
        let start_off = records_offset + start * unique_size;
        if key_slice
            .cmp(&data[start_off..start_off + cmp_len])
            .then(tie_ord)
            != std::cmp::Ordering::Greater
        {
            self.update_record(data, start, cur_buf);
            return start;
        }

        // Gallop forward: +1, +2, +4, +8, ... using direct compressed slice comparison!
        let mut lo = start;
        let mut step = 1usize;
        let hi;
        loop {
            let probe = (lo + step).min(vc - 1);
            let off = records_offset + probe * unique_size;
            match key_slice.cmp(&data[off..off + cmp_len]).then(tie_ord) {
                std::cmp::Ordering::Equal => {
                    self.update_record(data, probe, cur_buf);
                    return probe;
                }
                std::cmp::Ordering::Less => {
                    hi = probe;
                    break;
                }
                std::cmp::Ordering::Greater => {
                    if probe == vc - 1 {
                        return vc;
                    }
                    lo = probe;
                    step <<= 1;
                }
            }
        }

        // Binary search in `(lo + 1)..=hi` for lower bound
        let mut left = lo + 1;
        let mut right = hi;
        while left < right {
            let mid = left + (right - left) / 2;
            let off = records_offset + mid * unique_size;
            match key_slice.cmp(&data[off..off + cmp_len]).then(tie_ord) {
                std::cmp::Ordering::Greater => left = mid + 1,
                std::cmp::Ordering::Less | std::cmp::Ordering::Equal => right = mid,
            }
        }
        self.update_record(data, left, cur_buf);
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
            // Close the gap with one overlapping move of the whole tail.
            let dest = records_offset + index * unique_size;
            let tail_end = records_offset + self.value_count as usize * unique_size;
            data.copy_within(dest + unique_size..tail_end, dest);
            self.value_count -= 1;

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
            self.unique_positions = [0u8; N];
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

                // Open a slot with one overlapping move of the whole tail.
                let src = records_offset + index * unique_size;
                let tail_end = records_offset + self.value_count as usize * unique_size;
                data.copy_within(src..tail_end, src + unique_size);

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
                self.unique_positions = Self::compute_unique_positions(new_bitset);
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

        // `delete_record` never tightens the stored bitset, so after deletes it can mark fewer
        // bytes redundant than the records actually share and `needed_size` overestimates. If
        // the records fit under their tight bitset, recompress in place instead of splitting.
        let tight_bitset = Self::compute_bitset(&all_records);
        if tight_bitset != new_bitset && Self::get_page_size(tight_bitset, total) <= PAGE_SIZE {
            self.redundant_bitset = tight_bitset;
            self.redundant_count = tight_bitset.count_ones();
            self.unique_positions = Self::compute_unique_positions(tight_bitset);
            self.value_count = total as u32;
            Self::write_leaf_data(&mut *data, &all_records, tight_bitset, self.next_leaf);
            return Ok(None);
        }

        // Calculate left partition limit
        let left_reference = all_records[0];
        let mut left_bitset = BitSet::all_set();
        // Stays `total` if every record fits on the left (defensive; see the tight check above).
        let mut n_records_left = total;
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
        let mut n_records_right = total;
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
            self.unique_positions = Self::compute_unique_positions(left_bitset);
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
            self.unique_positions = Self::compute_unique_positions(left_bitset);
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
        let bs = BitSet::<N>::from_bytes(&data[8..8 + BitSet::<N>::BYTES]);
        self.redundant_bitset = bs;
        self.redundant_count = bs.count_ones();
        self.unique_positions = Self::compute_unique_positions(bs);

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
