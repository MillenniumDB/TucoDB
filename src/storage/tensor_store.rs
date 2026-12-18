//! Tensor stores: the vectors of one class (key, node|edge, dtype, dim), kept in extents
//! inside the `.db` (see [`crate::storage::extent`]).
//!
//! Slot records (header pages) and the extent directory go through the buffer pool, so the
//! rollback journal covers them like any other page. Vector bytes are read and written directly
//! on the `.db` file: a write only ever goes to a slot no committed state refers to (a free slot,
//! or one of a new extent), so it needs no undo. That is also why a slot freed inside a write
//! transaction is only put back on its free list at commit.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, RwLock};

use crate::catalog::stats::{CatalogStats, TensorStoreHeader, TensorTypeMeta};
use crate::catalog::tensor::{
    DistanceMetric, QueryTensor, Tensor, TensorDType, TensorElement, TensorSlice, TensorType,
    compute_metric,
};
use crate::error::{DatabaseError, Result};
use crate::storage::buffer_manager::BufferManager;
use crate::storage::extent::{
    self, DIR_ENTRIES_PER_PAGE, DIR_ENTRY_SIZE, EXTENT_CAP_PAGES, ExtentEntry, FreeExtents,
    NO_FREE_SLOT, SLOT_RECORD_SIZE, SlotRecord,
};
use crate::storage::lock::{lock_recover, write_recover};
use crate::storage::page::{PAGE_SIZE, PageId};
use crate::storage::vfs::{DbFile, OpenMode};

/// Minimum number of vectors before spawning worker threads for parallel scanning.
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_SCAN_THRESHOLD: u64 = 2048;

thread_local! {
    /// Reused by single-vector reads, one per datatype.
    static SCRATCH_F32: RefCell<ElementBuf> = const { RefCell::new(ElementBuf::F32(Vec::new())) };
    static SCRATCH_F64: RefCell<ElementBuf> = const { RefCell::new(ElementBuf::F64(Vec::new())) };
}

/// Tensor elements read from vector pages.
enum ElementBuf {
    F32(Vec<f32>),
    F64(Vec<f64>),
}

impl ElementBuf {
    fn new(dtype: TensorDType) -> Self {
        match dtype {
            TensorDType::F32 => Self::F32(Vec::new()),
            TensorDType::F64 => Self::F64(Vec::new()),
        }
    }

    /// Replaces the contents with the `len` elements at byte `offset` of `file`, which are read
    /// directly into place.
    fn read(&mut self, file: &DbFile, len: usize, offset: u64) -> Result<()> {
        fn read_into<T: TensorElement>(
            buf: &mut Vec<T>,
            file: &DbFile,
            len: usize,
            offset: u64,
        ) -> Result<()> {
            buf.resize(len, T::default());
            file.read_exact_at(T::as_bytes_mut(buf), offset)?;
            if cfg!(target_endian = "big") {
                buf.iter_mut().for_each(|v| *v = v.swap_bytes());
            }
            Ok(())
        }
        match self {
            Self::F32(v) => read_into(v, file, len, offset),
            Self::F64(v) => read_into(v, file, len, offset),
        }
    }

    /// The `dim` elements starting at element `start`.
    #[inline]
    fn tensor_at(&self, start: usize, dim: usize) -> TensorSlice<'_> {
        match self {
            Self::F32(v) => TensorSlice::F32(&v[start..start + dim]),
            Self::F64(v) => TensorSlice::F64(&v[start..start + dim]),
        }
    }
}

/// A slot's record, as [`TensorStore::slot_state`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotState {
    /// Holds the tensor of this entity (`NodeId.id` or `EdgeId.id`).
    Alive(u64),
    /// On its extent's free list.
    Free,
    /// Unreadable as either, or in no extent.
    Corrupt(String),
}

/// The free runs of extent pages of one graph, shared by all its tensor stores.
#[derive(Debug)]
pub struct ExtentAllocator {
    graph_id: u32,
    bm: Arc<BufferManager>,
    free: Mutex<FreeExtents>,
}

impl ExtentAllocator {
    pub fn new(graph_id: u32, bm: Arc<BufferManager>, free: FreeExtents) -> Self {
        Self {
            graph_id,
            bm,
            free: Mutex::new(free),
        }
    }

    /// `len` consecutive pages: the smallest free run that has them, else a free run that ends
    /// at the end of the file, extended, else new pages at the end of the file.
    fn allocate(&self, len: u32) -> Result<u32> {
        let mut free = lock_recover(&self.free);
        if let Some(start) = free.take(len) {
            return Ok(start);
        }
        let end = self.bm.page_count(self.graph_id)?;
        if let Some((start, have)) = free.take_tail(end) {
            match self.bm.reserve_pages(self.graph_id, len - have, Some(end)) {
                Ok(Some(_)) => return Ok(start),
                Ok(None) => free.insert(start, have),
                Err(e) => {
                    free.insert(start, have);
                    return Err(e);
                }
            }
        }
        let start = self.bm.reserve_pages(self.graph_id, len, None)?;
        Ok(start.expect("an unconditional reservation always succeeds"))
    }

    fn release(&self, start: u32, len: u32) {
        lock_recover(&self.free).insert(start, len);
    }

    /// The free runs, to persist.
    pub fn snapshot(&self) -> FreeExtents {
        lock_recover(&self.free).clone()
    }

    fn reset(&self, free: FreeExtents) {
        *lock_recover(&self.free) = free;
    }
}

#[derive(Debug)]
struct StoreState {
    /// The directory, in slot order; released extents stay, with `start_page == 0`.
    entries: Vec<ExtentEntry>,
    /// The directory's page chain.
    dir_pages: Vec<u32>,
    next_slot: u32,
    /// Indexes of live extents with a free slot.
    with_free: BTreeSet<usize>,
    live_extents: usize,
    tx_active: bool,
    /// Committed slots replaced or deleted in the current write transaction, freed at commit.
    deferred_frees: HashSet<u32>,
}

/// The vectors of one `(key_id, ty, is_edge)` class.
#[derive(Debug)]
pub struct TensorStore {
    pub key_id: u32,
    pub is_edge: bool,
    pub dtype: TensorDType,
    pub dim: u32,
    graph_id: u32,
    bm: Arc<BufferManager>,
    extents: Arc<ExtentAllocator>,
    read_only: bool,
    state: Mutex<StoreState>,
}

/// Heap element for bounded TopK selection during parallel tensor scans.
#[derive(Debug, Clone, Copy)]
struct HeapItem {
    score: f64,
    entity_id: u64,
    /// When `true` (ASC order), larger scores sit at the top of the max-heap so they get evicted first.
    /// When `false` (DESC order), smaller scores sit at the top of the max-heap so they get evicted first.
    ascending: bool,
}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.score.to_bits() == other.score.to_bits() && self.entity_id == other.entity_id
    }
}

impl Eq for HeapItem {}

impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        let ord = self
            .score
            .total_cmp(&other.score)
            .then_with(|| self.entity_id.cmp(&other.entity_id));
        if self.ascending { ord } else { ord.reverse() }
    }
}

/// Live extents that sit next to each other on disk, read with one direct read.
struct ScanRun {
    extents: Vec<ExtentEntry>,
}

impl ScanRun {
    fn first_data_page(&self) -> u32 {
        self.extents[0].first_data_page()
    }
}

impl TensorStore {
    /// Opens the node or edge store of `meta`, reading its extent directory.
    pub fn open(
        bm: Arc<BufferManager>,
        graph_id: u32,
        extents: Arc<ExtentAllocator>,
        meta: &TensorTypeMeta,
        is_edge: bool,
        read_only: bool,
    ) -> Result<Self> {
        let TensorStoreHeader {
            next_slot,
            dir_root,
        } = meta.store(is_edge);
        let store = Self {
            key_id: meta.key_id,
            is_edge,
            dtype: meta.ty.dtype,
            dim: meta.ty.dim,
            graph_id,
            bm,
            extents,
            read_only,
            state: Mutex::new(StoreState {
                entries: Vec::new(),
                dir_pages: Vec::new(),
                next_slot,
                with_free: BTreeSet::new(),
                live_extents: 0,
                tx_active: false,
                deferred_frees: HashSet::new(),
            }),
        };
        let mut st = store.state.lock().unwrap();
        let page_count = store.bm.page_count(graph_id)?;
        let mut page = dir_root;
        while page != 0 {
            if page >= page_count || st.dir_pages.len() > page_count as usize {
                return Err(store.corrupt(format!("bad tensor directory page {page}")));
            }
            st.dir_pages.push(page);
            let guard = store.bm.get_page(PageId::new(graph_id, page))?;
            let data = guard.read();
            let next = u32::from_le_bytes(data[0..4].try_into().unwrap());
            let count = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
            if count > DIR_ENTRIES_PER_PAGE {
                return Err(
                    store.corrupt(format!("tensor directory page {page} has {count} entries"))
                );
            }
            for i in 0..count {
                let (_, off) = extent::dir_entry_position(i);
                st.entries
                    .push(ExtentEntry::decode(&data[off..off + DIR_ENTRY_SIZE]));
            }
            page = next;
        }
        let StoreState {
            entries,
            with_free,
            live_extents,
            ..
        } = &mut *st;
        for (i, e) in entries.iter().enumerate() {
            if !e.is_released() {
                if e.free_head != NO_FREE_SLOT {
                    with_free.insert(i);
                }
                *live_extents += 1;
            }
        }
        if st.entries.last().is_some_and(|e| e.end_slot() > next_slot) {
            return Err(store.corrupt("tensor directory goes past the store's last slot".into()));
        }
        drop(st);
        Ok(store)
    }

    fn corrupt(&self, msg: String) -> DatabaseError {
        let path = self.bm.graph_path(self.graph_id).unwrap_or_default();
        DatabaseError::CorruptedDatabase(
            path,
            format!(
                "tensor key {} {}[{}] ({}): {msg}",
                self.key_id,
                self.dtype,
                self.dim,
                if self.is_edge { "edges" } else { "nodes" }
            ),
        )
    }

    fn check_writable(&self) -> Result<()> {
        if self.read_only {
            return Err(DatabaseError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Cannot write tensors to a read-only database",
            )));
        }
        Ok(())
    }

    #[inline]
    pub fn vector_byte_len(&self) -> usize {
        self.dtype.byte_len(self.dim as usize)
    }

    /// One past the last slot id handed out.
    pub fn slot_count(&self) -> u32 {
        self.state.lock().unwrap().next_slot
    }

    /// The live extents, in slot order.
    pub fn extents(&self) -> Vec<ExtentEntry> {
        let st = self.state.lock().unwrap();
        st.entries
            .iter()
            .filter(|e| !e.is_released())
            .copied()
            .collect()
    }

    /// The first page of the extent directory, and every page of it.
    pub fn directory_pages(&self) -> Vec<u32> {
        self.state.lock().unwrap().dir_pages.clone()
    }

    pub fn begin_tx(&self) {
        let mut st = self.state.lock().unwrap();
        st.tx_active = true;
        st.deferred_frees.clear();
    }

    fn vector_offset(&self, e: &ExtentEntry, local: u32) -> u64 {
        e.first_data_page() as u64 * PAGE_SIZE as u64 + local as u64 * self.vector_byte_len() as u64
    }

    fn read_record(&self, e: &ExtentEntry, local: u32) -> Result<[u8; SLOT_RECORD_SIZE]> {
        let (page, off) = extent::record_position(local);
        let guard = self
            .bm
            .get_page(PageId::new(self.graph_id, e.start_page + page))?;
        let data = guard.read();
        Ok(data[off..off + SLOT_RECORD_SIZE].try_into().unwrap())
    }

    fn write_record(
        &self,
        e: &ExtentEntry,
        local: u32,
        rec: &[u8; SLOT_RECORD_SIZE],
    ) -> Result<()> {
        let (page, off) = extent::record_position(local);
        let guard = self
            .bm
            .get_page(PageId::new(self.graph_id, e.start_page + page))?;
        guard.write()[off..off + SLOT_RECORD_SIZE].copy_from_slice(rec);
        Ok(())
    }

    /// The slot records of `e`, read through the pool.
    fn read_records(&self, e: &ExtentEntry) -> Result<Vec<u8>> {
        let mut out = vec![0u8; e.capacity as usize * SLOT_RECORD_SIZE];
        for (p, chunk) in out.chunks_mut(PAGE_SIZE).enumerate() {
            let guard = self
                .bm
                .get_page(PageId::new(self.graph_id, e.start_page + p as u32))?;
            chunk.copy_from_slice(&guard.read()[..chunk.len()]);
        }
        Ok(out)
    }

    fn write_dir_entry(&self, st: &StoreState, idx: usize) -> Result<()> {
        let (p, off) = extent::dir_entry_position(idx);
        let guard = self
            .bm
            .get_page(PageId::new(self.graph_id, st.dir_pages[p]))?;
        guard.write()[off..off + DIR_ENTRY_SIZE].copy_from_slice(&st.entries[idx].encode());
        Ok(())
    }

    /// Appends `e` to the directory, adding a page to the chain if the last one is full.
    fn push_dir_entry(&self, st: &mut StoreState, e: ExtentEntry) -> Result<usize> {
        let idx = st.entries.len();
        let (p, _) = extent::dir_entry_position(idx);
        if p == st.dir_pages.len() {
            let page = self.bm.allocate_page(self.graph_id)?;
            if let Some(&last) = st.dir_pages.last() {
                let prev = self.bm.get_page(PageId::new(self.graph_id, last))?;
                prev.write()[0..4].copy_from_slice(&page.page_number().to_le_bytes());
            }
            st.dir_pages.push(page.page_number());
        }
        st.entries.push(e);
        let guard = self
            .bm
            .get_page(PageId::new(self.graph_id, st.dir_pages[p]))?;
        let count = (idx % DIR_ENTRIES_PER_PAGE + 1) as u32;
        guard.write()[4..8].copy_from_slice(&count.to_le_bytes());
        drop(guard);
        self.write_dir_entry(st, idx)?;
        Ok(idx)
    }

    /// Allocates a new extent, its slots all free, and returns its index.
    fn new_extent(&self, st: &mut StoreState) -> Result<usize> {
        let s = self.vector_byte_len();
        let data_pages = extent::data_pages(s, extent::growth_target(st.live_extents));
        let capacity = extent::capacity(s, data_pages);
        let header_pages = extent::header_pages(capacity);
        let first_slot = st.next_slot;
        let next_slot = first_slot.checked_add(capacity).ok_or_else(|| {
            DatabaseError::QueryExecution("Tensor store slot count overflow".into())
        })?;
        let start = self.extents.allocate(header_pages + data_pages)?;
        // Vector pages are written directly: no cached frame may shadow or overwrite them.
        self.bm.discard_pages(
            self.graph_id,
            start + header_pages..start + header_pages + data_pages,
        )?;
        for p in 0..header_pages {
            let guard = self.bm.get_page(PageId::new(self.graph_id, start + p))?;
            let mut data = guard.write();
            data.fill(0);
            let first = p * extent::RECORDS_PER_PAGE as u32;
            let last = (first + extent::RECORDS_PER_PAGE as u32).min(capacity);
            for local in first..last {
                let next = if local + 1 < capacity {
                    local + 1
                } else {
                    NO_FREE_SLOT
                };
                let off = (local - first) as usize * SLOT_RECORD_SIZE;
                data[off..off + SLOT_RECORD_SIZE]
                    .copy_from_slice(&extent::encode_free_record(next));
            }
        }
        let idx = self.push_dir_entry(
            st,
            ExtentEntry {
                first_slot,
                start_page: start,
                data_pages,
                capacity,
                alive: 0,
                free_head: 0,
            },
        )?;
        st.next_slot = next_slot;
        st.with_free.insert(idx);
        st.live_extents += 1;
        Ok(idx)
    }

    /// Writes a validated tensor into a free slot (of a new extent if none is free) and returns
    /// `(slot_id, hash32)`. A tensor it replaces is freed separately, with [`Self::free_slot`] on
    /// the store that holds it, which may be another one.
    pub fn put_tensor(&self, entity_id: u64, tensor: &Tensor) -> Result<(u32, u32)> {
        self.check_writable()?;
        if tensor.tensor_type() != TensorType::new(self.dtype, self.dim) {
            return Err(DatabaseError::SchemaError(format!(
                "Tensor value does not match store schema (expected {}[{}])",
                self.dtype, self.dim
            )));
        }
        let tensor = tensor.as_slice();
        let (raw_bytes, norm, h32) = (tensor.to_bytes(), tensor.norm(), tensor.hash32());

        let mut st = self.state.lock().unwrap();
        let idx = match st.with_free.first() {
            Some(&idx) => idx,
            None => self.new_extent(&mut st)?,
        };
        let e = st.entries[idx];
        let local = e.free_head;
        let next = match extent::decode_record(&self.read_record(&e, local)?) {
            SlotRecord::Free(next) => next,
            _ => {
                return Err(self.corrupt(format!(
                    "free-list slot {} is not marked free",
                    e.first_slot + local
                )));
            }
        };
        self.bm
            .write_direct(self.graph_id, &raw_bytes, self.vector_offset(&e, local))?;
        self.write_record(&e, local, &extent::encode_alive_record(entity_id, norm))?;
        let entry = &mut st.entries[idx];
        entry.free_head = next;
        entry.alive += 1;
        if next == NO_FREE_SLOT {
            st.with_free.remove(&idx);
        }
        self.write_dir_entry(&st, idx)?;
        Ok((e.first_slot + local, h32))
    }

    /// Frees `slot_id`: at commit if a write transaction is active (its vector must survive a
    /// rollback), at once otherwise.
    pub fn free_slot(&self, slot_id: u32) -> Result<()> {
        self.check_writable()?;
        let mut st = self.state.lock().unwrap();
        if st.tx_active {
            st.deferred_frees.insert(slot_id);
            Ok(())
        } else {
            self.apply_free(&mut st, slot_id)
        }
    }

    /// Puts `slot_id` on its extent's free list; releases the extent if it is then empty.
    fn apply_free(&self, st: &mut StoreState, slot_id: u32) -> Result<()> {
        let idx = extent::find_extent(&st.entries, slot_id)
            .filter(|&i| !st.entries[i].is_released())
            .ok_or_else(|| self.corrupt(format!("slot {slot_id} is in no extent")))?;
        let e = st.entries[idx];
        let local = slot_id - e.first_slot;
        if !matches!(
            extent::decode_record(&self.read_record(&e, local)?),
            SlotRecord::Alive { .. }
        ) {
            return Err(self.corrupt(format!("freeing slot {slot_id}, which holds no tensor")));
        }
        let entry = &mut st.entries[idx];
        entry.alive -= 1;
        if entry.alive == 0 {
            // Empty: the whole run goes back to the shared list; its slot ids are retired.
            let (start, len) = (entry.start_page, entry.total_pages());
            entry.start_page = 0;
            entry.free_head = NO_FREE_SLOT;
            st.with_free.remove(&idx);
            st.live_extents -= 1;
            self.extents.release(start, len);
        } else {
            self.write_record(&e, local, &extent::encode_free_record(e.free_head))?;
            entry.free_head = local;
            st.with_free.insert(idx);
        }
        self.write_dir_entry(st, idx)
    }

    /// First half of a commit: frees the slots deferred by the transaction (header and
    /// directory pages, journaled) and returns the header to persist in the catalog.
    pub fn prepare_commit(&self) -> Result<TensorStoreHeader> {
        let mut st = self.state.lock().unwrap();
        let mut deferred: Vec<u32> = st.deferred_frees.drain().collect();
        deferred.sort_unstable();
        for slot in deferred {
            self.apply_free(&mut st, slot)?;
        }
        Ok(Self::header_of(&st))
    }

    fn header_of(st: &StoreState) -> TensorStoreHeader {
        TensorStoreHeader {
            next_slot: st.next_slot,
            dir_root: st.dir_pages.first().copied().unwrap_or(0),
        }
    }

    /// The header to persist in the catalog, without applying deferred frees.
    pub fn current_header(&self) -> TensorStoreHeader {
        Self::header_of(&self.state.lock().unwrap())
    }

    /// Finalizes a commit after the `.db` has committed.
    pub fn finish_commit(&self) {
        let mut st = self.state.lock().unwrap();
        st.deferred_frees.clear();
        st.tx_active = false;
    }

    /// The state of `slot_id`, for integrity checks.
    pub fn slot_state(&self, slot_id: u32) -> Result<SlotState> {
        let e = {
            let st = self.state.lock().unwrap();
            match extent::find_extent(&st.entries, slot_id) {
                Some(i) if !st.entries[i].is_released() => st.entries[i],
                _ => {
                    return Ok(SlotState::Corrupt(format!(
                        "slot {slot_id} is in no extent"
                    )));
                }
            }
        };
        Ok(
            match extent::decode_record(&self.read_record(&e, slot_id - e.first_slot)?) {
                SlotRecord::Alive { entity_id, .. } => SlotState::Alive(entity_id),
                SlotRecord::Free(_) => SlotState::Free,
                SlotRecord::Corrupt(f) => {
                    SlotState::Corrupt(format!("slot {slot_id} has flag {f}"))
                }
            },
        )
    }

    /// The raw record of `slot_id`, which must be in a live extent.
    pub fn slot_record(&self, slot_id: u32) -> Result<SlotRecord> {
        let e = self.extent_of(slot_id)?;
        Ok(extent::decode_record(
            &self.read_record(&e, slot_id - e.first_slot)?,
        ))
    }

    /// The extent of `slot_id`.
    fn extent_of(&self, slot_id: u32) -> Result<ExtentEntry> {
        let st = self.state.lock().unwrap();
        extent::find_extent(&st.entries, slot_id)
            .map(|i| st.entries[i])
            .filter(|e| !e.is_released())
            .ok_or_else(|| self.corrupt(format!("slot {slot_id} is in no extent")))
    }

    /// Calls `f` with the tensor at `slot_id`, read into a buffer that is reused between calls.
    fn with_tensor<R>(&self, slot_id: u32, f: impl FnOnce(TensorSlice) -> R) -> Result<R> {
        let e = self.extent_of(slot_id)?;
        let offset = self.vector_offset(&e, slot_id - e.first_slot);
        let scratch = match self.dtype {
            TensorDType::F32 => &SCRATCH_F32,
            TensorDType::F64 => &SCRATCH_F64,
        };
        scratch.with_borrow_mut(|buf| {
            let dim = self.dim as usize;
            self.bm
                .with_file(self.graph_id, |file| buf.read(file, dim, offset))??;
            Ok(f(buf.tensor_at(0, dim)))
        })
    }

    /// Copies the tensor at `slot_id`.
    pub fn read_tensor(&self, slot_id: u32) -> Result<Tensor> {
        self.with_tensor(slot_id, |tensor| tensor.to_tensor())
    }

    /// Whether the tensor at `slot_id` equals `target`, without allocating a copy of it.
    pub fn equals_slot(&self, slot_id: u32, target: &Tensor) -> Result<bool> {
        if target.tensor_type() != TensorType::new(self.dtype, self.dim) {
            return Ok(false);
        }
        self.with_tensor(slot_id, |tensor| tensor == target.as_slice())
    }

    /// Computes a distance / similarity metric between `query` and the stored vector at `slot_id`
    /// using thread-local reusable scratch buffers (zero heap allocations in steady state).
    pub fn distance_to_slot(
        &self,
        slot_id: u32,
        metric: DistanceMetric,
        query: &QueryTensor,
    ) -> Result<Option<f64>> {
        if query.dim() != self.dim as usize {
            return Ok(None);
        }

        let norm = if metric.requires_norm() {
            if query.norm() == 0.0 {
                return Ok(None);
            }
            let e = self.extent_of(slot_id)?;
            let Some((_, slot_norm)) =
                extent::decode_alive(&self.read_record(&e, slot_id - e.first_slot)?)
            else {
                return Ok(None);
            };
            if slot_norm == 0.0 {
                return Ok(None);
            }
            slot_norm
        } else {
            0.0
        };

        self.with_tensor(slot_id, |tensor| {
            compute_metric(metric, query.as_slice(), query.norm(), tensor, norm)
        })
    }

    /// The live extents and the slots freed in the current transaction (which readers no
    /// longer see).
    fn snapshot(&self) -> (Vec<ExtentEntry>, HashSet<u32>) {
        let st = self.state.lock().unwrap();
        (
            st.entries
                .iter()
                .filter(|e| !e.is_released())
                .copied()
                .collect(),
            st.deferred_frees.clone(),
        )
    }

    /// Collects entity IDs that currently have an ALIVE slot producing a non-NULL distance
    /// for `metric` (all ALIVE slots, excluding zero-norm vectors for cosine metrics).
    pub fn collect_valid_entity_ids(&self, metric: DistanceMetric) -> Result<Vec<u64>> {
        let (extents, deferred) = self.snapshot();
        let mut ids = Vec::new();
        for e in &extents {
            let records = self.read_records(e)?;
            for (local, rec) in records.as_chunks::<SLOT_RECORD_SIZE>().0.iter().enumerate() {
                if !deferred.is_empty() && deferred.contains(&(e.first_slot + local as u32)) {
                    continue;
                }
                if let Some((eid, norm)) = extent::decode_alive(rec)
                    && !(metric.requires_norm() && norm == 0.0)
                {
                    ids.push(eid);
                }
            }
        }
        Ok(ids)
    }

    /// Groups `extents` into runs of extents that follow each other on disk, each spanning at
    /// most [`EXTENT_CAP_PAGES`] pages unless one extent alone is bigger: a scan's units of work.
    fn scan_runs(extents: Vec<ExtentEntry>) -> Vec<ScanRun> {
        let mut runs: Vec<ScanRun> = Vec::new();
        for e in extents {
            if let Some(run) = runs.last_mut() {
                let last = run.extents.last().unwrap();
                let span = e.start_page + e.total_pages() - run.extents[0].start_page;
                if last.start_page + last.total_pages() == e.start_page && span <= EXTENT_CAP_PAGES
                {
                    run.extents.push(e);
                    continue;
                }
            }
            runs.push(ScanRun { extents: vec![e] });
        }
        runs
    }

    /// Returns up to `top_n` `(score, entity_id)` pairs sorted in the requested order
    /// (`ascending == true` for smallest scores first, `false` for largest scores first).
    pub fn parallel_top_k_scan<F>(
        &self,
        metric: DistanceMetric,
        query: &QueryTensor,
        top_n: usize,
        ascending: bool,
        entity_filter: F,
    ) -> Result<Vec<(f64, u64)>>
    where
        F: Fn(u64) -> bool + Sync,
    {
        if top_n == 0 || query.dim() != self.dim as usize {
            return Ok(Vec::new());
        }
        if metric.requires_norm() && query.norm() == 0.0 {
            return Ok(Vec::new());
        }

        let (extents, deferred) = self.snapshot();
        if extents.is_empty() {
            return Ok(Vec::new());
        }
        let alive: u64 = extents.iter().map(|e| e.alive as u64).sum();
        let runs = Self::scan_runs(extents);

        #[cfg(not(target_arch = "wasm32"))]
        let num_threads = if alive < PARALLEL_SCAN_THRESHOLD {
            1
        } else {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .min(16)
        };
        #[cfg(target_arch = "wasm32")]
        let num_threads = {
            let _ = alive;
            1usize
        };
        let num_threads = num_threads.min(runs.len());

        let dim = self.dim as usize;
        let elem = self.dtype.elem_size();
        let db_path = self.bm.graph_path(self.graph_id)?;

        // Workers take the next run when they finish one, so that a slow one delays nobody.
        let next_run = AtomicUsize::new(0);
        let worker = || -> Result<Vec<HeapItem>> {
            // Reads through one handle can wait for each other (they do on Windows), so each worker
            // opens its own. If that fails, the shared one works too. The probe catches a lock that
            // blocks other handles (the engine locks only a byte past the data; see `try_lock_file`).
            let own_file = (num_threads > 1)
                .then(|| self.bm.vfs().open(&db_path, OpenMode::Read).ok())
                .flatten()
                .filter(|f: &DbFile| f.read_exact_at(&mut [0u8; 1], 0).is_ok());
            let mut heap: BinaryHeap<HeapItem> = BinaryHeap::with_capacity(top_n.min(1024) + 1);
            let mut buf = ElementBuf::new(self.dtype);
            let mut candidates: Vec<(usize, u64, f64)> = Vec::new();

            loop {
                let i = next_run.fetch_add(1, AtomicOrdering::Relaxed);
                let Some(run) = runs.get(i) else {
                    break;
                };
                // `(element offset in the read, entity, norm)` of the slots that can be in the
                // result; the read is skipped if there are none.
                candidates.clear();
                let base_page = run.first_data_page();
                let mut end_byte = 0u64;
                for e in &run.extents {
                    let records = self.read_records(e)?;
                    let page_off = (e.first_data_page() - base_page) as u64 * PAGE_SIZE as u64;
                    for (local, rec) in records.as_chunks::<SLOT_RECORD_SIZE>().0.iter().enumerate()
                    {
                        if !deferred.is_empty() && deferred.contains(&(e.first_slot + local as u32))
                        {
                            continue;
                        }
                        let Some((eid, norm)) = extent::decode_alive(rec) else {
                            continue;
                        };
                        if (norm == 0.0 && metric.requires_norm()) || !entity_filter(eid) {
                            continue;
                        }
                        let byte = page_off + (local * dim * elem) as u64;
                        candidates.push(((byte as usize) / elem, eid, norm));
                        end_byte = end_byte.max(byte + (dim * elem) as u64);
                    }
                }
                if candidates.is_empty() {
                    continue;
                }
                let offset = base_page as u64 * PAGE_SIZE as u64;
                let len = end_byte as usize / elem;
                match &own_file {
                    Some(f) => buf.read(f, len, offset)?,
                    None => self
                        .bm
                        .with_file(self.graph_id, |f| buf.read(f, len, offset))??,
                }
                for &(start, entity_id, norm) in &candidates {
                    let tensor = buf.tensor_at(start, dim);
                    if let Some(score) =
                        compute_metric(metric, query.as_slice(), query.norm(), tensor, norm)
                    {
                        push_bounded(
                            &mut heap,
                            HeapItem {
                                score,
                                entity_id,
                                ascending,
                            },
                            top_n,
                        );
                    }
                }
            }
            Ok(heap.into_vec())
        };

        #[cfg(target_arch = "wasm32")]
        let partial_results = [worker()];
        #[cfg(not(target_arch = "wasm32"))]
        let partial_results: Vec<Result<Vec<HeapItem>>> = if num_threads <= 1 {
            vec![worker()]
        } else {
            std::thread::scope(|scope| {
                let handles: Vec<_> = (0..num_threads).map(|_| scope.spawn(worker)).collect();
                handles
                    .into_iter()
                    .map(|h| h.join().expect("tensor scan worker panicked"))
                    .collect()
            })
        };
        let mut merged: BinaryHeap<HeapItem> = BinaryHeap::with_capacity(top_n.min(1024) + 1);
        for res in partial_results {
            for item in res? {
                push_bounded(&mut merged, item, top_n);
            }
        }

        let mut items = merged.into_vec();
        items.sort();
        Ok(items
            .into_iter()
            .map(|it| (it.score, it.entity_id))
            .collect())
    }
}

/// Adds `item` to the best `top_n` items in `heap`.
fn push_bounded(heap: &mut BinaryHeap<HeapItem>, item: HeapItem, top_n: usize) {
    if heap.len() < top_n {
        heap.push(item);
    } else if let Some(&worst) = heap.peek()
        && item < worst
    {
        heap.pop();
        heap.push(item);
    }
}

/// [`TensorStore::parallel_top_k_scan`] over several stores: the ones of a key with the
/// dimension of the query, which hold different datatypes.
pub fn top_k_scan(
    stores: &[Arc<TensorStore>],
    metric: DistanceMetric,
    query: &QueryTensor,
    top_n: usize,
    ascending: bool,
    entity_filter: impl Fn(u64) -> bool + Sync,
) -> Result<Vec<(f64, u64)>> {
    let mut hits = Vec::new();
    for store in stores {
        hits.extend(store.parallel_top_k_scan(metric, query, top_n, ascending, &entity_filter)?);
    }
    if stores.len() > 1 {
        let item = |&(score, entity_id): &(f64, u64)| HeapItem {
            score,
            entity_id,
            ascending,
        };
        hits.sort_by_key(item);
        hits.truncate(top_n);
    }
    Ok(hits)
}

/// Manages all open `TensorStore`s of a single `GraphCatalog`.
#[derive(Debug)]
pub struct TensorStoreManager {
    graph_id: u32,
    bm: Arc<BufferManager>,
    read_only: bool,
    extents: Arc<ExtentAllocator>,
    /// By `(key_id, ty, is_edge)`.
    stores: RwLock<HashMap<(u32, TensorType, bool), Arc<TensorStore>>>,
    tx_active: Mutex<bool>,
}

impl TensorStoreManager {
    pub fn new(bm: Arc<BufferManager>, graph_id: u32, read_only: bool) -> Self {
        Self {
            graph_id,
            extents: Arc::new(ExtentAllocator::new(
                graph_id,
                bm.clone(),
                FreeExtents::default(),
            )),
            bm,
            read_only,
            stores: RwLock::new(HashMap::new()),
            tx_active: Mutex::new(false),
        }
    }

    /// Forgets every open store (they reopen lazily from the catalog) and takes the free
    /// extent list of `stats`.
    pub fn sync_from_stats(&self, stats: &CatalogStats) {
        write_recover(&self.stores).clear();
        self.extents.reset(stats.free_extents.clone());
    }

    /// Returns an already-open store for `(key_id, ty, is_edge)` if one exists.
    pub fn get_store(
        &self,
        key_id: u32,
        ty: TensorType,
        is_edge: bool,
    ) -> Option<Arc<TensorStore>> {
        self.stores
            .read()
            .unwrap()
            .get(&(key_id, ty, is_edge))
            .cloned()
    }

    /// Gets or lazily opens the node or edge store of `meta`.
    pub fn get_or_open_store(
        &self,
        meta: &TensorTypeMeta,
        is_edge: bool,
    ) -> Result<Arc<TensorStore>> {
        let id = (meta.key_id, meta.ty, is_edge);
        if let Some(existing) = self.get_store(id.0, id.1, id.2) {
            return Ok(existing);
        }

        let mut map = self.stores.write().unwrap();
        if let Some(existing) = map.get(&id) {
            return Ok(existing.clone());
        }

        let store = Arc::new(TensorStore::open(
            self.bm.clone(),
            self.graph_id,
            self.extents.clone(),
            meta,
            is_edge,
            self.read_only,
        )?);
        if *self.tx_active.lock().unwrap() {
            store.begin_tx();
        }
        map.insert(id, store.clone());
        Ok(store)
    }

    /// Starts a write transaction across all currently open tensor stores.
    pub fn begin_tx(&self) {
        *self.tx_active.lock().unwrap() = true;
        let map = self.stores.read().unwrap();
        for store in map.values() {
            store.begin_tx();
        }
    }

    /// Applies every store's deferred frees and copies the store headers and the free extent
    /// list into `stats`, before they are saved.
    pub fn prepare_commit(&self, stats: &mut CatalogStats) -> Result<()> {
        let map = self.stores.read().unwrap();
        for (&(key_id, ty, is_edge), store) in map.iter() {
            let header = store.prepare_commit()?;
            if let Some(meta) = stats.tensor_types.get_mut(key_id, ty) {
                meta.set_store(is_edge, header);
            }
        }
        stats.free_extents = self.extents.snapshot();
        Ok(())
    }

    /// Copies the store headers and the free extent list into `stats`.
    pub fn sync_headers_to_stats(&self, stats: &mut CatalogStats) {
        let map = self.stores.read().unwrap();
        for (&(key_id, ty, is_edge), store) in map.iter() {
            if let Some(meta) = stats.tensor_types.get_mut(key_id, ty) {
                meta.set_store(is_edge, store.current_header());
            }
        }
        stats.free_extents = self.extents.snapshot();
    }

    /// Finalizes commit after `.db` has atomically committed.
    pub fn finish_commit(&self) {
        let map = self.stores.read().unwrap();
        for store in map.values() {
            store.finish_commit();
        }
        *self.tx_active.lock().unwrap() = false;
    }

    /// After a `.db` rollback: forgets the open stores, whose pages the rollback restored, and
    /// takes the committed free extent list of `fresh_stats`.
    pub fn rollback_from_stats(&self, fresh_stats: &CatalogStats) {
        self.sync_from_stats(fresh_stats);
        *lock_recover(&self.tx_active) = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::tensor::QueryTensor;
    use crate::storage::vfs::{MemFs, Vfs};

    const F32X3: TensorType = TensorType::new(TensorDType::F32, 3);

    struct Fixture {
        bm: Arc<BufferManager>,
        g: u32,
        mgr: TensorStoreManager,
        stats: CatalogStats,
    }

    impl Fixture {
        fn new() -> Self {
            let vfs = Vfs::Memory(MemFs::new());
            let bm = BufferManager::with_page_count_and_vfs(64, vfs).unwrap();
            let g = bm.register_graph("/g.db").unwrap();
            bm.append_page(g).unwrap(); // page 0, as the catalog root would be
            bm.flush_graph(g).unwrap();
            let mut stats = CatalogStats::new();
            stats.tensor_types.find_or_add(1, F32X3).unwrap();
            let mgr = TensorStoreManager::new(bm.clone(), g, false);
            Self { bm, g, mgr, stats }
        }

        fn store(&self) -> Arc<TensorStore> {
            let meta = *self.stats.tensor_types.get(1, F32X3).unwrap();
            self.mgr.get_or_open_store(&meta, false).unwrap()
        }

        fn begin(&self) {
            self.bm.begin_write_tx(self.g).unwrap();
            self.mgr.begin_tx();
        }

        fn commit(&mut self) {
            self.mgr.prepare_commit(&mut self.stats).unwrap();
            self.bm.commit_write_tx(self.g).unwrap();
            self.mgr.finish_commit();
        }

        /// The catalog state a rollback goes back to.
        fn snapshot(&self) -> CatalogStats {
            let mut s = CatalogStats::new();
            s.tensor_types = self.stats.tensor_types.clone();
            s.free_extents = self.stats.free_extents.clone();
            s
        }

        fn rollback(&mut self, committed: CatalogStats) {
            self.bm.rollback_write_tx(self.g).unwrap();
            self.mgr.rollback_from_stats(&committed);
            self.stats = committed;
        }
    }

    fn t(v: [f32; 3]) -> Tensor {
        Tensor::from_numbers(&v.map(f64::from), TensorDType::F32).unwrap()
    }

    #[test]
    fn put_read_free_reuse_and_release() {
        let mut f = Fixture::new();
        f.begin();
        let s = f.store();
        let (a, _) = s.put_tensor(10, &t([1.0, 2.0, 3.0])).unwrap();
        let (b, _) = s.put_tensor(11, &t([4.0, 5.0, 6.0])).unwrap();
        assert_eq!((a, b), (0, 1));
        assert_eq!(s.read_tensor(b).unwrap(), t([4.0, 5.0, 6.0]));
        assert_eq!(s.slot_state(a).unwrap(), SlotState::Alive(10));
        // Freed in a transaction: still alive until commit, and not reused meanwhile.
        s.free_slot(a).unwrap();
        assert_eq!(s.slot_state(a).unwrap(), SlotState::Alive(10));
        let (c, _) = s.put_tensor(12, &t([7.0, 8.0, 9.0])).unwrap();
        assert_eq!(c, 2);
        f.commit();
        assert_eq!(s.slot_state(a).unwrap(), SlotState::Free);
        assert!(f.stats.free_extents.is_empty());

        // Reused after the commit.
        f.begin();
        assert_eq!(s.put_tensor(13, &t([0.0, 0.0, 1.0])).unwrap().0, a);
        // Free all three: the extent is released to the shared list.
        for slot in [a, b, c] {
            s.free_slot(slot).unwrap();
        }
        f.commit();
        assert!(s.extents().is_empty());
        let data = extent::data_pages(12, 8);
        let total = extent::header_pages(extent::capacity(12, data)) + data;
        assert_eq!(f.stats.free_extents.total_pages(), total as u64);

        // A new extent takes the free run back; slot ids are never reused.
        f.begin();
        let (d, _) = s.put_tensor(14, &t([1.0, 1.0, 1.0])).unwrap();
        assert!(d >= extent::capacity(12, extent::data_pages(12, 8)));
        f.commit();
        assert!(f.stats.free_extents.is_empty());
        assert_eq!(s.read_tensor(d).unwrap(), t([1.0, 1.0, 1.0]));
    }

    #[test]
    fn rollback_restores_and_reopen_reads_directory() {
        let mut f = Fixture::new();
        f.begin();
        let s = f.store();
        let (a, _) = s.put_tensor(1, &t([1.0, 0.0, 0.0])).unwrap();
        f.commit();
        let committed = f.snapshot();
        let pages = f.bm.page_count(f.g).unwrap();

        f.begin();
        let s = f.store();
        s.free_slot(a).unwrap();
        // Enough tensors to need more extents.
        for i in 0..4000u64 {
            s.put_tensor(100 + i, &t([i as f32, 1.0, 2.0])).unwrap();
        }
        assert!(s.extents().len() > 1);
        f.rollback(committed);
        assert_eq!(f.bm.page_count(f.g).unwrap(), pages);

        let s = f.store();
        assert_eq!(s.extents().len(), 1);
        assert_eq!(s.slot_state(a).unwrap(), SlotState::Alive(1));
        assert_eq!(s.read_tensor(a).unwrap(), t([1.0, 0.0, 0.0]));
        assert_eq!(s.put_tensor(2, &t([2.0, 0.0, 0.0])).unwrap().0, a + 1);
    }

    #[test]
    fn many_extents_and_directory_pages_survive_reopen() {
        let mut f = Fixture::new();
        f.begin();
        let s = f.store();
        let n = 20_000u64;
        for i in 0..n {
            s.put_tensor(i, &t([i as f32, -(i as f32), 0.5])).unwrap();
        }
        // Delete every other one, then commit and reopen from the catalog alone.
        for slot in (0..n as u32).step_by(2) {
            s.free_slot(slot).unwrap();
        }
        f.commit();
        f.mgr.sync_from_stats(&f.stats);
        let s = f.store();
        for slot in [1u32, 999, 19_999] {
            assert_eq!(s.slot_state(slot).unwrap(), SlotState::Alive(slot as u64));
            assert_eq!(
                s.read_tensor(slot).unwrap(),
                t([slot as f32, -(slot as f32), 0.5])
            );
        }
        assert_eq!(s.slot_state(0).unwrap(), SlotState::Free);
        let ids = s
            .collect_valid_entity_ids(DistanceMetric::Euclidean)
            .unwrap();
        assert_eq!(ids.len(), n as usize / 2);
    }

    #[test]
    fn scan_matches_brute_force() {
        let mut f = Fixture::new();
        f.begin();
        let s = f.store();
        let n = 5_000u64;
        let vec_of = |i: u64| [(i % 97) as f32, (i % 13) as f32 - 6.0, (i / 50) as f32];
        for i in 0..n {
            s.put_tensor(i, &t(vec_of(i))).unwrap();
        }
        // Deferred frees are invisible to the scan.
        for slot in (0..n as u32).step_by(3) {
            s.free_slot(slot).unwrap();
        }
        let q = QueryTensor::new(t([3.0, -1.0, 7.0]));
        let filter = |id: u64| !id.is_multiple_of(5);
        let got = s
            .parallel_top_k_scan(DistanceMetric::Euclidean, &q, 25, true, filter)
            .unwrap();

        let mut want: Vec<(f64, u64)> = (0..n)
            .filter(|&i| i % 3 != 0 && filter(i))
            .map(|i| {
                let v = vec_of(i);
                let d = v
                    .iter()
                    .zip([3.0f32, -1.0, 7.0])
                    .map(|(a, b)| ((a - b) as f64).powi(2))
                    .sum::<f64>()
                    .sqrt();
                (d, i)
            })
            .collect();
        want.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        want.truncate(25);
        assert_eq!(got.len(), 25);
        for (g, w) in got.iter().zip(&want) {
            assert!((g.0 - w.0).abs() < 1e-9 && g.1 == w.1, "{got:?}\n{want:?}");
        }
        f.commit();
    }

    #[test]
    fn runs_merge_adjacent_extents_up_to_the_cap() {
        let e = |start_page, data_pages| ExtentEntry {
            first_slot: 0,
            start_page,
            data_pages,
            capacity: 10,
            alive: 1,
            free_head: NO_FREE_SLOT,
        };
        // 1 header page each.
        let runs =
            TensorStore::scan_runs(vec![e(10, 9), e(20, 19), e(40, 39), e(200, 9), e(210, 250)]);
        let sizes: Vec<usize> = runs.iter().map(|r| r.extents.len()).collect();
        assert_eq!(sizes, [3, 1, 1]);
    }
}
