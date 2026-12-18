//! Extents: runs of consecutive `.db` pages that hold the tensors of one class
//! (key, node|edge, dtype, dim).
//!
//! An extent is `[header pages][vector pages]`. The vector pages are a plain array of `s`-byte
//! vectors, which cross page boundaries. The header pages hold one [`SLOT_RECORD_SIZE`]-byte
//! record per vector (see [`encode_alive_record`]); free records link into a free list local to
//! the extent. Each class lists its extents in a directory ([`ExtentEntry`]).
//!
//! This module is the pure logic: sizing, the shared list of free extents, and the codecs.

use std::collections::BTreeMap;

use crate::storage::page::PAGE_SIZE;

/// Size of one slot record in an extent's header pages:
/// `[0..6]: entity id (BE u48)`, `[6]: flag (1 alive, 0 free)`, `[7]: reserved`,
/// `[8..16]: norm (f64 LE) when alive, or `[next_free: u32 LE, 0u32]` when free`.
pub const SLOT_RECORD_SIZE: usize = 16;

/// Slot records in one header page.
pub const RECORDS_PER_PAGE: usize = PAGE_SIZE / SLOT_RECORD_SIZE;

/// End of a free list (local slot index).
pub const NO_FREE_SLOT: u32 = u32::MAX;

/// Vector pages the first extent of a class aims for.
pub const FIRST_EXTENT_PAGES: u32 = 8;

/// Vector pages an extent aims for at most: 1 MiB, also a scan's unit of work.
pub const EXTENT_CAP_PAGES: u32 = 256;

const FLAG_FREE: u8 = 0;
const FLAG_ALIVE: u8 = 1;

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// Pages of `s`-byte vectors that leave no byte over: `s / gcd(s, PAGE_SIZE)`.
pub fn zero_waste_period(s: usize) -> u32 {
    (s as u64 / gcd(s as u64, PAGE_SIZE as u64)) as u32
}

/// Fewest pages that hold one `s`-byte vector.
pub fn min_data_pages(s: usize) -> u32 {
    s.div_ceil(PAGE_SIZE) as u32
}

/// Vector pages to aim for in the `nth` (0-based) extent of a class: 8, 16, 32, … up to the cap.
pub fn growth_target(nth: usize) -> u32 {
    let shift = nth.min(16) as u32;
    (FIRST_EXTENT_PAGES << shift).min(EXTENT_CAP_PAGES)
}

/// Vector pages of an extent of `s`-byte vectors that aims for `need` pages.
///
/// The multiple of [`zero_waste_period`] nearest to `need`, if it is within `need / 2`;
/// otherwise the page count in `need..=need + 3` that wastes the fewest bytes. Never fewer than
/// one vector needs.
pub fn data_pages(s: usize, need: u32) -> u32 {
    let need = need.max(min_data_pages(s)) as u64;
    let k0 = zero_waste_period(s) as u64;
    let lo = need / k0 * k0;
    let hi = lo + k0;
    let nearest = if lo > 0 && need - lo <= hi - need {
        lo
    } else {
        hi
    };
    if nearest.abs_diff(need) <= need / 2 {
        return nearest as u32;
    }
    let waste = |p: u64| (p * PAGE_SIZE as u64) % s as u64;
    (need..=need + 3).min_by_key(|&p| (waste(p), p)).unwrap() as u32
}

/// Vectors in `data_pages` pages of `s`-byte vectors.
pub fn capacity(s: usize, data_pages: u32) -> u32 {
    (data_pages as u64 * PAGE_SIZE as u64 / s as u64) as u32
}

/// Header pages for `capacity` slot records.
pub fn header_pages(capacity: u32) -> u32 {
    (capacity as usize).div_ceil(RECORDS_PER_PAGE) as u32
}

/// The page and byte offset in it of local slot `local`'s record, relative to the extent start.
pub fn record_position(local: u32) -> (u32, usize) {
    let local = local as usize;
    (
        (local / RECORDS_PER_PAGE) as u32,
        (local % RECORDS_PER_PAGE) * SLOT_RECORD_SIZE,
    )
}

#[inline]
pub fn encode_alive_record(entity_id: u64, norm: f64) -> [u8; SLOT_RECORD_SIZE] {
    let mut rec = [0u8; SLOT_RECORD_SIZE];
    rec[0..6].copy_from_slice(&entity_id.to_be_bytes()[2..8]);
    rec[6] = FLAG_ALIVE;
    rec[8..16].copy_from_slice(&norm.to_le_bytes());
    rec
}

#[inline]
pub fn encode_free_record(next_free: u32) -> [u8; SLOT_RECORD_SIZE] {
    let mut rec = [0u8; SLOT_RECORD_SIZE];
    rec[6] = FLAG_FREE;
    rec[8..12].copy_from_slice(&next_free.to_le_bytes());
    rec
}

/// A slot record, decoded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SlotRecord {
    /// Holds the tensor of this entity, whose norm is given.
    Alive { entity_id: u64, norm: f64 },
    /// On the extent's free list; the next free local slot.
    Free(u32),
    /// Neither: the flag byte.
    Corrupt(u8),
}

#[inline]
pub fn decode_record(rec: &[u8]) -> SlotRecord {
    match rec[6] {
        FLAG_ALIVE => {
            let mut id = [0u8; 8];
            id[2..8].copy_from_slice(&rec[0..6]);
            SlotRecord::Alive {
                entity_id: u64::from_be_bytes(id),
                norm: f64::from_le_bytes(rec[8..16].try_into().unwrap()),
            }
        }
        FLAG_FREE => SlotRecord::Free(u32::from_le_bytes(rec[8..12].try_into().unwrap())),
        f => SlotRecord::Corrupt(f),
    }
}

/// The entity and norm of an alive record, if it is one.
#[inline]
pub fn decode_alive(rec: &[u8]) -> Option<(u64, f64)> {
    match decode_record(rec) {
        SlotRecord::Alive { entity_id, norm } => Some((entity_id, norm)),
        _ => None,
    }
}

/// One extent of a class, as its directory lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtentEntry {
    /// Slot id of the extent's first vector. Slot ids of a class are never reused.
    pub first_slot: u32,
    /// First page (of the header), or 0 once the extent was released.
    pub start_page: u32,
    pub data_pages: u32,
    /// Vectors the extent holds.
    pub capacity: u32,
    /// Slots that hold a tensor.
    pub alive: u32,
    /// First free local slot, or [`NO_FREE_SLOT`].
    pub free_head: u32,
}

/// Bytes of an [`ExtentEntry`] in a directory page.
pub const DIR_ENTRY_SIZE: usize = 24;
/// Directory page layout: `[next_page u32][entry_count u32][entries]`.
pub const DIR_HEADER_SIZE: usize = 8;
/// Entries in one directory page.
pub const DIR_ENTRIES_PER_PAGE: usize = (PAGE_SIZE - DIR_HEADER_SIZE) / DIR_ENTRY_SIZE;

impl ExtentEntry {
    pub fn header_pages(&self) -> u32 {
        header_pages(self.capacity)
    }

    pub fn total_pages(&self) -> u32 {
        self.header_pages() + self.data_pages
    }

    pub fn first_data_page(&self) -> u32 {
        self.start_page + self.header_pages()
    }

    /// One past the last slot id.
    pub fn end_slot(&self) -> u32 {
        self.first_slot + self.capacity
    }

    pub fn is_released(&self) -> bool {
        self.start_page == 0
    }

    pub fn encode(&self) -> [u8; DIR_ENTRY_SIZE] {
        let mut out = [0u8; DIR_ENTRY_SIZE];
        for (i, v) in [
            self.first_slot,
            self.start_page,
            self.data_pages,
            self.capacity,
            self.alive,
            self.free_head,
        ]
        .into_iter()
        .enumerate()
        {
            out[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        out
    }

    pub fn decode(b: &[u8]) -> Self {
        let f = |i: usize| u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap());
        Self {
            first_slot: f(0),
            start_page: f(1),
            data_pages: f(2),
            capacity: f(3),
            alive: f(4),
            free_head: f(5),
        }
    }
}

/// Where entry `idx` of a directory sits: (page index in the chain, byte offset in the page).
pub fn dir_entry_position(idx: usize) -> (usize, usize) {
    (
        idx / DIR_ENTRIES_PER_PAGE,
        DIR_HEADER_SIZE + (idx % DIR_ENTRIES_PER_PAGE) * DIR_ENTRY_SIZE,
    )
}

/// The index of the entry of `entries` (ordered by `first_slot`) that holds `slot`.
pub fn find_extent(entries: &[ExtentEntry], slot: u32) -> Option<usize> {
    let idx = entries
        .partition_point(|e| e.first_slot <= slot)
        .checked_sub(1)?;
    (slot < entries[idx].end_slot()).then_some(idx)
}

/// Free runs of pages that once held extents, shared by every class: `start -> len`.
/// Adjacent runs are always merged.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FreeExtents(BTreeMap<u32, u32>);

impl FreeExtents {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The runs, ordered by start page.
    pub fn iter(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.0.iter().map(|(&s, &l)| (s, l))
    }

    pub fn total_pages(&self) -> u64 {
        self.0.values().map(|&l| l as u64).sum()
    }

    /// Adds the run `start..start + len`, merging it with the runs next to it.
    pub fn insert(&mut self, mut start: u32, mut len: u32) {
        if len == 0 {
            return;
        }
        if let Some((&ps, &pl)) = self.0.range(..start).next_back() {
            debug_assert!(ps + pl <= start, "free extents overlap");
            if ps + pl == start {
                self.0.remove(&ps);
                start = ps;
                len += pl;
            }
        }
        if let Some(nl) = self.0.remove(&(start + len)) {
            len += nl;
        }
        debug_assert!(
            self.0.range(start..start + len).next().is_none(),
            "free extents overlap"
        );
        self.0.insert(start, len);
    }

    /// Takes `len` pages from the smallest run that has them (the lowest one among equals),
    /// keeping the rest of the run free. `None` if no run is big enough.
    pub fn take(&mut self, len: u32) -> Option<u32> {
        let (start, run) = self
            .0
            .iter()
            .filter(|&(_, &l)| l >= len)
            .min_by_key(|&(&s, &l)| (l, s))
            .map(|(&s, &l)| (s, l))?;
        self.0.remove(&start);
        if run > len {
            self.0.insert(start + len, run - len);
        }
        Some(start)
    }

    /// Removes and returns the run that ends exactly at page `end` (the end of the file), so
    /// that it can be extended.
    pub fn take_tail(&mut self, end: u32) -> Option<(u32, u32)> {
        let (&start, &len) = self.0.range(..end).next_back()?;
        (start + len == end).then(|| {
            self.0.remove(&start);
            (start, len)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waste(s: usize, pages: u32) -> u64 {
        (pages as u64 * PAGE_SIZE as u64) % s as u64
    }

    #[test]
    fn zero_waste_at_the_cap_for_common_types() {
        // f32 and f64 at common embedding sizes.
        for dim in [
            3usize, 64, 100, 128, 256, 384, 512, 768, 1024, 1536, 3072, 4096,
        ] {
            for elem in [4usize, 8] {
                let s = dim * elem;
                let pages = data_pages(s, EXTENT_CAP_PAGES);
                assert_eq!(waste(s, pages), 0, "dim {dim} x {elem}B -> {pages} pages");
                assert!(pages.abs_diff(EXTENT_CAP_PAGES) <= EXTENT_CAP_PAGES / 2);
            }
        }
    }

    #[test]
    fn sizing_examples() {
        // f32x768: 3072 B, period 3.
        assert_eq!(zero_waste_period(3072), 3);
        assert_eq!(data_pages(3072, 8), 9);
        assert_eq!(data_pages(3072, 256), 255);
        assert_eq!(capacity(3072, 255), 340);
        assert_eq!(header_pages(340), 2);
        // f32x100: 400 B, period 25, too far from 8: least waste in 8..=11 is 9 (64 B).
        assert_eq!(data_pages(400, 8), 9);
        assert_eq!(data_pages(400, 256), 250);
        // A vector larger than the target: at least one vector.
        assert_eq!(data_pages(65_536 * 8, 8), 128);
        assert_eq!(capacity(65_536 * 8, 128), 1);
        // Odd size with a huge period: least waste in need..=need+3.
        let s = 4099;
        let p = data_pages(s, 16);
        assert!((16..=19).contains(&p));
    }

    #[test]
    fn growth() {
        let targets: Vec<u32> = (0..8).map(growth_target).collect();
        assert_eq!(targets, [8, 16, 32, 64, 128, 256, 256, 256]);
        assert_eq!(growth_target(usize::MAX), EXTENT_CAP_PAGES);
    }

    #[test]
    fn records_round_trip() {
        let rec = encode_alive_record(0x0000_1234_5678_9ABC, 2.5);
        assert_eq!(
            decode_record(&rec),
            SlotRecord::Alive {
                entity_id: 0x1234_5678_9ABC,
                norm: 2.5
            }
        );
        assert_eq!(decode_record(&encode_free_record(7)), SlotRecord::Free(7));
        assert_eq!(
            decode_record(&encode_free_record(NO_FREE_SLOT)),
            SlotRecord::Free(NO_FREE_SLOT)
        );
        let mut bad = rec;
        bad[6] = 9;
        assert_eq!(decode_record(&bad), SlotRecord::Corrupt(9));
        assert_eq!(record_position(0), (0, 0));
        assert_eq!(record_position(256), (1, 0));
        assert_eq!(record_position(257), (1, 16));
    }

    #[test]
    fn entries_round_trip_and_lookup() {
        let e = ExtentEntry {
            first_slot: 12,
            start_page: 40,
            data_pages: 9,
            capacity: 12,
            alive: 3,
            free_head: 5,
        };
        assert_eq!(ExtentEntry::decode(&e.encode()), e);
        assert_eq!(e.header_pages(), 1);
        assert_eq!(e.total_pages(), 10);
        assert_eq!(e.first_data_page(), 41);

        let mk = |first_slot, capacity| ExtentEntry {
            first_slot,
            capacity,
            ..e
        };
        let entries = [mk(0, 12), mk(12, 24), mk(36, 48)];
        assert_eq!(find_extent(&entries, 0), Some(0));
        assert_eq!(find_extent(&entries, 11), Some(0));
        assert_eq!(find_extent(&entries, 12), Some(1));
        assert_eq!(find_extent(&entries, 83), Some(2));
        assert_eq!(find_extent(&entries, 84), None);
        assert_eq!(find_extent(&[], 0), None);

        assert_eq!(dir_entry_position(0), (0, DIR_HEADER_SIZE));
        assert_eq!(
            dir_entry_position(DIR_ENTRIES_PER_PAGE),
            (1, DIR_HEADER_SIZE)
        );
        const { assert!(DIR_HEADER_SIZE + DIR_ENTRIES_PER_PAGE * DIR_ENTRY_SIZE <= PAGE_SIZE) };
    }

    #[test]
    fn free_extents_merge_best_fit_and_tail() {
        let mut f = FreeExtents::default();
        f.insert(10, 5);
        f.insert(20, 3);
        f.insert(15, 5); // bridges 10..15 and 20..23
        assert_eq!(f.iter().collect::<Vec<_>>(), [(10, 13)]);

        f.insert(40, 4);
        f.insert(50, 8);
        // Best fit: the 4-page run for a 4-page request, not the bigger ones.
        assert_eq!(f.take(4), Some(40));
        // Split: a 3-page request from the 8-page run (smallest that fits) keeps 5 free.
        assert_eq!(f.take(3), Some(50));
        assert_eq!(f.iter().collect::<Vec<_>>(), [(10, 13), (53, 5)]);
        // Nothing big enough.
        assert_eq!(f.take(14), None);
        assert_eq!(f.total_pages(), 18);

        // Tail: only a run ending exactly at the end of the file.
        assert_eq!(f.take_tail(60), None);
        assert_eq!(f.take_tail(58), Some((53, 5)));
        assert_eq!(f.iter().collect::<Vec<_>>(), [(10, 13)]);
    }
}
