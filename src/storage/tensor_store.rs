use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use crate::catalog::stats::{CatalogStats, NO_FREE_TENSOR_SLOT, TensorKeyMeta};
use crate::catalog::tensor::{
    DistanceMetric, QueryTensor, TensorDType, compute_metric_f32, compute_metric_f64, hash32_f32,
    hash32_f64, norm_f32, norm_f64,
};
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::storage::journal::SidecarUndo;
use crate::storage::vfs::{DbFile, OpenMode, Vfs};
use crate::storage::lock::{lock_recover, write_recover};

/// Fixed byte size of each slot entry in a `.meta` sidecar file:
/// `[0..6]: entity_id (BE u48)`, `[6]: flags (1=alive, 0=free)`, `[7]: reserved`,
/// `[8..16]: norm (f64 LE) when alive, or [next_free: u32 LE, 0u32] when free`.
pub const META_RECORD_SIZE: usize = 16;

const FLAG_FREE: u8 = 0;
const FLAG_ALIVE: u8 = 1;

/// Target sequential read chunk size per worker thread (~2 MB).
const SCAN_CHUNK_BYTES: usize = 2 * 1024 * 1024;

/// Minimum slot count before spawning worker threads for parallel scanning.
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_SCAN_THRESHOLD: u32 = 2048;

thread_local! {
    static SCRATCH_BYTES: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static SCRATCH_F32: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
    static SCRATCH_F64: RefCell<Vec<f64>> = const { RefCell::new(Vec::new()) };
}

/// Returns the `.vec` sidecar path for `(key_id, is_edge)` inside `graph_dir`.
pub fn tensor_vec_path(graph_dir: &Path, key_id: u32, is_edge: bool) -> PathBuf {
    let kind = if is_edge { "edge" } else { "node" };
    graph_dir.join(format!("tensor_k{}_{}.vec", key_id, kind))
}

/// Returns the `.meta` sidecar path for `(key_id, is_edge)` inside `graph_dir`.
pub fn tensor_meta_path(graph_dir: &Path, key_id: u32, is_edge: bool) -> PathBuf {
    let kind = if is_edge { "edge" } else { "node" };
    graph_dir.join(format!("tensor_k{}_{}.meta", key_id, kind))
}

/// Whether `file_name` is a tensor sidecar (`tensor_k<id>_<node|edge>.<vec|meta>`).
pub fn is_tensor_sidecar_name(file_name: &str) -> bool {
    let Some((id, rest)) = file_name
        .strip_prefix("tensor_k")
        .and_then(|r| r.split_once('_'))
    else {
        return false;
    };
    !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
        && matches!(rest, "node.vec" | "node.meta" | "edge.vec" | "edge.meta")
}

#[inline]
pub fn encode_alive_meta(entity_id: u64, norm: f64) -> [u8; META_RECORD_SIZE] {
    let mut rec = [0u8; META_RECORD_SIZE];
    rec[0] = ((entity_id >> 40) & 0xFF) as u8;
    rec[1] = ((entity_id >> 32) & 0xFF) as u8;
    rec[2] = ((entity_id >> 24) & 0xFF) as u8;
    rec[3] = ((entity_id >> 16) & 0xFF) as u8;
    rec[4] = ((entity_id >> 8) & 0xFF) as u8;
    rec[5] = (entity_id & 0xFF) as u8;
    rec[6] = FLAG_ALIVE;
    rec[7] = 0;
    rec[8..16].copy_from_slice(&norm.to_le_bytes());
    rec
}

#[inline]
pub fn encode_free_meta(next_free: u32) -> [u8; META_RECORD_SIZE] {
    let mut rec = [0u8; META_RECORD_SIZE];
    rec[6] = FLAG_FREE;
    rec[8..12].copy_from_slice(&next_free.to_le_bytes());
    rec
}

#[inline]
fn decode_entity_id_6(bytes: &[u8]) -> u64 {
    ((bytes[0] as u64) << 40)
        | ((bytes[1] as u64) << 32)
        | ((bytes[2] as u64) << 24)
        | ((bytes[3] as u64) << 16)
        | ((bytes[4] as u64) << 8)
        | (bytes[5] as u64)
}

#[inline]
fn decode_meta_record(rec: &[u8]) -> Option<(u64, f64)> {
    if rec[6] != FLAG_ALIVE {
        return None;
    }
    let entity_id = decode_entity_id_6(&rec[0..6]);
    let norm = f64::from_le_bytes(rec[8..16].try_into().unwrap());
    Some((entity_id, norm))
}

#[inline]
fn decode_free_next(rec: &[u8]) -> u32 {
    u32::from_le_bytes(rec[8..12].try_into().unwrap())
}

#[inline]
fn bytes_to_f32_vec(bytes: &[u8], out: &mut Vec<f32>) {
    out.clear();
    out.reserve(bytes.len() / 4);
    for chunk in bytes.as_chunks::<4>().0 {
        out.push(f32::from_le_bytes(*chunk));
    }
}

#[inline]
fn bytes_to_f64_vec(bytes: &[u8], out: &mut Vec<f64>) {
    out.clear();
    out.reserve(bytes.len() / 8);
    for chunk in bytes.as_chunks::<8>().0 {
        out.push(f64::from_le_bytes(*chunk));
    }
}

#[derive(Debug)]
struct StoreRuntimeState {
    slot_count: u32,
    free_head: u32,
    committed_slot_count: u32,
    committed_free_head: u32,
    tx_active: bool,
    /// Committed slots replaced/deleted in the current write transaction (not overwritten until commit).
    deferred_frees: HashSet<u32>,
    /// ALIVE `.meta` records for committed free slots reused in the current write transaction.
    /// They are kept in memory (overlaying `.meta` for readers) and written in `prepare_commit`,
    /// because overwriting a committed free-list record in place would corrupt the committed
    /// free list on rollback or crash.
    pending_alive: HashMap<u32, [u8; META_RECORD_SIZE]>,
    /// Original 16-byte `.meta` snapshots of committed slots overwritten at commit (reused free
    /// slots and deferred frees), restored by an in-memory rollback. Crash recovery uses the
    /// copies logged in the `.db` journal instead.
    meta_undo: Vec<(u32, [u8; META_RECORD_SIZE])>,
    /// `.meta` writes planned by `prepare_commit`, in order, for `apply_commit`.
    planned_meta: Vec<(u32, [u8; META_RECORD_SIZE])>,
    dirty: bool,
    /// The sidecar files were created by this handle and their directory entries are not yet
    /// known to be durable.
    created_files: bool,
}

/// A slot's `.meta` record, as [`TensorFileStore::slot_state`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotState {
    /// Holds the tensor of this entity (`NodeId.id` or `EdgeId.id`).
    Alive(u64),
    /// On the free list; the next free slot.
    Free(u32),
    /// Unreadable as either.
    Corrupt(String),
}

/// Sidecar `.vec` + `.meta` storage for one `(key_id, is_edge)` tensor collection.
#[derive(Debug)]
pub struct TensorFileStore {
    pub key_id: u32,
    pub is_edge: bool,
    pub dtype: TensorDType,
    pub dim: u32,
    pub vec_path: PathBuf,
    pub meta_path: PathBuf,
    vec_file: DbFile,
    meta_file: DbFile,
    read_only: bool,
    state: Mutex<StoreRuntimeState>,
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

impl TensorFileStore {
    /// [`Self::open_or_create_on`] the operating system's file system.
    #[cfg(feature = "os-fs")]
    #[allow(clippy::too_many_arguments)]
    pub fn open_or_create(
        graph_dir: &Path,
        key_id: u32,
        is_edge: bool,
        dtype: TensorDType,
        dim: u32,
        slot_count: u32,
        free_head: u32,
        read_only: bool,
    ) -> Result<Self> {
        Self::open_or_create_on(
            &Vfs::Os, graph_dir, key_id, is_edge, dtype, dim, slot_count, free_head, read_only,
        )
    }

    /// Opens (creating if missing, unless `read_only`) the `.vec` and `.meta` sidecars of
    /// `(key_id, is_edge)` in `graph_dir` on `vfs`.
    #[allow(clippy::too_many_arguments)]
    pub fn open_or_create_on(
        vfs: &Vfs,
        graph_dir: &Path,
        key_id: u32,
        is_edge: bool,
        dtype: TensorDType,
        dim: u32,
        slot_count: u32,
        free_head: u32,
        read_only: bool,
    ) -> Result<Self> {
        let vec_path = tensor_vec_path(graph_dir, key_id, is_edge);
        let meta_path = tensor_meta_path(graph_dir, key_id, is_edge);

        let mode = if read_only {
            OpenMode::Read
        } else {
            OpenMode::ReadWriteCreate
        };
        let open_file = |p: &Path| -> Result<DbFile> { Ok(vfs.open(p, mode)?) };

        let created_files = !read_only && !(vfs.exists(&vec_path) && vfs.exists(&meta_path));
        let vec_file = open_file(&vec_path)?;
        let meta_file = open_file(&meta_path)?;

        // Crash recovery: if a previous uncommitted write appended slots before crashing,
        // truncate `.vec` and `.meta` back to the committed `slot_count` from `.db`.
        let expected_vec_bytes = (slot_count as u64) * (dtype.byte_len(dim as usize) as u64);
        let expected_meta_bytes = (slot_count as u64) * (META_RECORD_SIZE as u64);

        if !read_only {
            if vec_file.len()? > expected_vec_bytes {
                vec_file.set_len(expected_vec_bytes)?;
            }
            if meta_file.len()? > expected_meta_bytes {
                meta_file.set_len(expected_meta_bytes)?;
            }
        }

        Ok(Self {
            key_id,
            is_edge,
            dtype,
            dim,
            vec_path,
            meta_path,
            vec_file,
            meta_file,
            read_only,
            state: Mutex::new(StoreRuntimeState {
                slot_count,
                free_head,
                committed_slot_count: slot_count,
                committed_free_head: free_head,
                tx_active: false,
                deferred_frees: HashSet::new(),
                pending_alive: HashMap::new(),
                meta_undo: Vec::new(),
                planned_meta: Vec::new(),
                dirty: false,
                created_files,
            }),
        })
    }

    #[inline]
    pub fn vector_byte_len(&self) -> usize {
        self.dtype.byte_len(self.dim as usize)
    }

    pub fn slot_count(&self) -> u32 {
        self.state.lock().unwrap().slot_count
    }

    pub fn begin_tx(&self) {
        let mut st = self.state.lock().unwrap();
        st.tx_active = true;
        st.committed_slot_count = st.slot_count;
        st.committed_free_head = st.free_head;
        st.deferred_frees.clear();
        st.pending_alive.clear();
        st.meta_undo.clear();
        st.planned_meta.clear();
    }

    /// Writes a validated tensor value into an available (or appended) slot and returns
    /// `(slot_id, hash32)`. When `old_slot` is `Some`, its slot is deferred-freed (if inside a
    /// write transaction) or immediately freed (outside a transaction).
    pub fn put_tensor(
        &self,
        entity_id: u64,
        value: &Value,
        old_slot: Option<u32>,
    ) -> Result<(u32, u32)> {
        if self.read_only {
            return Err(DatabaseError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Cannot write tensors to a read-only database",
            )));
        }

        let (raw_bytes, norm, h32) = match (self.dtype, value) {
            (TensorDType::F32, Value::TensorF32(vals)) if vals.len() == self.dim as usize => {
                let mut buf = Vec::with_capacity(vals.len() * 4);
                for &v in vals.iter() {
                    let c = if v == 0.0 { 0.0f32 } else { v };
                    buf.extend_from_slice(&c.to_le_bytes());
                }
                (buf, norm_f32(vals), hash32_f32(vals))
            }
            (TensorDType::F64, Value::TensorF64(vals)) if vals.len() == self.dim as usize => {
                let mut buf = Vec::with_capacity(vals.len() * 8);
                for &v in vals.iter() {
                    let c = if v == 0.0 { 0.0f64 } else { v };
                    buf.extend_from_slice(&c.to_le_bytes());
                }
                (buf, norm_f64(vals), hash32_f64(vals))
            }
            _ => {
                return Err(DatabaseError::SchemaError(format!(
                    "Tensor value does not match store schema (expected {}[{}])",
                    self.dtype, self.dim
                )));
            }
        };

        let mut st = self.state.lock().unwrap();

        // Allocate a free slot (its vector bytes are safe to overwrite because no committed row
        // points to it) or append a new slot at the tail.
        let mut reused_free_slot = false;
        let slot_id = if st.free_head != NO_FREE_TENSOR_SLOT {
            let reused = st.free_head;
            let mut prev_meta = [0u8; META_RECORD_SIZE];
            self.meta_file
                .read_exact_at(&mut prev_meta, (reused as u64) * (META_RECORD_SIZE as u64))?;
            if prev_meta[6] != FLAG_FREE {
                return Err(DatabaseError::CorruptedDatabase(
                    self.meta_path.clone(),
                    format!("Tensor free-list slot {reused} is not marked free"),
                ));
            }
            st.free_head = decode_free_next(&prev_meta);
            reused_free_slot = true;
            reused
        } else {
            let next = st.slot_count;
            st.slot_count = st.slot_count.checked_add(1).ok_or_else(|| {
                DatabaseError::QueryExecution("Tensor store slot count overflow".into())
            })?;
            next
        };

        let vec_offset = (slot_id as u64) * (self.vector_byte_len() as u64);
        let meta_offset = (slot_id as u64) * (META_RECORD_SIZE as u64);
        let meta_rec = encode_alive_meta(entity_id, norm);

        self.vec_file.write_all_at(&raw_bytes, vec_offset)?;
        if reused_free_slot && st.tx_active {
            // Keep the committed FREE record (and its next-free link) on disk until commit.
            st.pending_alive.insert(slot_id, meta_rec);
        } else {
            self.meta_file.write_all_at(&meta_rec, meta_offset)?;
        }
        st.dirty = true;

        if let Some(old) = old_slot {
            if st.tx_active {
                st.deferred_frees.insert(old);
            } else {
                let free_rec = encode_free_meta(st.free_head);
                self.meta_file
                    .write_all_at(&free_rec, (old as u64) * (META_RECORD_SIZE as u64))?;
                st.free_head = old;
            }
        }

        Ok((slot_id, h32))
    }

    /// Marks `slot_id` for reclamation (deferred until commit if a write transaction is active).
    pub fn free_slot(&self, slot_id: u32) -> Result<()> {
        if self.read_only {
            return Err(DatabaseError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Cannot free tensor slot in a read-only database",
            )));
        }

        let mut st = self.state.lock().unwrap();
        if st.tx_active {
            st.deferred_frees.insert(slot_id);
        } else {
            let free_rec = encode_free_meta(st.free_head);
            self.meta_file
                .write_all_at(&free_rec, (slot_id as u64) * (META_RECORD_SIZE as u64))?;
            st.free_head = slot_id;
            st.dirty = true;
        }
        Ok(())
    }

    /// First half of a commit. Plans the `.meta` writes that touch committed slots (reused free
    /// slots become ALIVE, deferred frees join the free list) without writing them, and passes
    /// `log` their before-images and the files' committed lengths, for the `.db` journal.
    /// Returns `(slot_count, free_head)` to be persisted in `.db`'s catalog. The writes happen
    /// in [`Self::apply_commit`], after the journal is synced: a committed record is never
    /// overwritten before its undo is durable.
    pub fn prepare_commit(
        &self,
        log: &mut dyn FnMut(SidecarUndo) -> Result<()>,
    ) -> Result<(u32, u32)> {
        let mut st = self.state.lock().unwrap();
        let committed = st.committed_slot_count;
        let touches_files =
            st.dirty || !st.pending_alive.is_empty() || !st.deferred_frees.is_empty();
        if !touches_files {
            return Ok((st.slot_count, st.free_head));
        }
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (vec_name, meta_name) = (name(&self.vec_path), name(&self.meta_path));
        log(SidecarUndo::Length {
            file: vec_name,
            len: (committed as u64) * (self.vector_byte_len() as u64),
        })?;
        log(SidecarUndo::Length {
            file: meta_name.clone(),
            len: (committed as u64) * (META_RECORD_SIZE as u64),
        })?;

        // Reused free slots first, so a deferred free of the same slot (reused, then replaced
        // or deleted in this transaction) comes later and wins.
        let mut pending: Vec<(u32, [u8; META_RECORD_SIZE])> = st.pending_alive.drain().collect();
        pending.sort_unstable_by_key(|(slot, _)| *slot);
        let mut deferred: Vec<u32> = st.deferred_frees.iter().copied().collect();
        deferred.sort_unstable();
        let mut planned = Vec::with_capacity(pending.len() + deferred.len());
        planned.extend(pending);
        for slot_id in deferred {
            planned.push((slot_id, encode_free_meta(st.free_head)));
            st.free_head = slot_id;
        }

        let mut logged = HashSet::new();
        for &(slot_id, _) in &planned {
            if slot_id >= committed || !logged.insert(slot_id) {
                continue; // Appended in this transaction (undone by truncation), or logged.
            }
            let meta_offset = (slot_id as u64) * (META_RECORD_SIZE as u64);
            let mut old_meta = [0u8; META_RECORD_SIZE];
            self.meta_file.read_exact_at(&mut old_meta, meta_offset)?;
            log(SidecarUndo::Bytes {
                file: meta_name.clone(),
                offset: meta_offset,
                bytes: old_meta.to_vec(),
            })?;
            st.meta_undo.push((slot_id, old_meta));
        }
        st.dirty |= !planned.is_empty();
        st.planned_meta = planned;
        Ok((st.slot_count, st.free_head))
    }

    /// [`Self::prepare_commit`] and [`Self::apply_commit`] at once, with no journal: the
    /// `.meta` changes are not crash safe. For tests and tools that run outside a `.db`
    /// transaction.
    pub fn prepare_and_apply_without_journal(&self) -> Result<(u32, u32)> {
        let header = self.prepare_commit(&mut |_| Ok(()))?;
        self.apply_commit()?;
        Ok(header)
    }

    /// Second half of a commit, once the journal holding the undo is synced: writes the planned
    /// `.meta` records and syncs `.vec` and `.meta`. Returns whether the files were created by
    /// this handle (their directory entries then need a sync before the commit point).
    pub fn apply_commit(&self) -> Result<bool> {
        let mut st = self.state.lock().unwrap();
        for (slot_id, rec) in std::mem::take(&mut st.planned_meta) {
            self.meta_file
                .write_all_at(&rec, (slot_id as u64) * (META_RECORD_SIZE as u64))?;
        }
        if st.dirty {
            self.vec_file.sync_all()?;
            self.meta_file.sync_all()?;
            st.dirty = false;
        }
        Ok(std::mem::take(&mut st.created_files))
    }

    /// Finalizes commit after `.db` has atomically committed.
    pub fn finish_commit(&self) {
        let mut st = self.state.lock().unwrap();
        st.committed_slot_count = st.slot_count;
        st.committed_free_head = st.free_head;
        st.deferred_frees.clear();
        st.pending_alive.clear();
        st.meta_undo.clear();
        st.planned_meta.clear();
        st.tx_active = false;
    }

    /// Returns current `(slot_count, free_head)` for non-transactional stats syncing.
    pub fn current_header(&self) -> (u32, u32) {
        let st = self.state.lock().unwrap();
        (st.slot_count, st.free_head)
    }

    /// Rolls back sidecar files to `(committed_slot_count, committed_free_head)`.
    pub fn rollback_to(&self, committed_slot_count: u32, committed_free_head: u32) -> Result<()> {
        let mut st = lock_recover(&self.state);
        if !self.read_only {
            for (slot_id, old_meta) in st.meta_undo.drain(..).rev() {
                if slot_id < committed_slot_count {
                    let meta_offset = (slot_id as u64) * (META_RECORD_SIZE as u64);
                    self.meta_file.write_all_at(&old_meta, meta_offset)?;
                }
            }
            let expected_vec =
                (committed_slot_count as u64) * (self.vector_byte_len() as u64);
            let expected_meta = (committed_slot_count as u64) * (META_RECORD_SIZE as u64);
            if self.vec_file.len()? != expected_vec {
                self.vec_file.set_len(expected_vec)?;
            }
            if self.meta_file.len()? != expected_meta {
                self.meta_file.set_len(expected_meta)?;
            }
        }
        st.slot_count = committed_slot_count;
        st.free_head = committed_free_head;
        st.committed_slot_count = committed_slot_count;
        st.committed_free_head = committed_free_head;
        st.deferred_frees.clear();
        st.pending_alive.clear();
        st.meta_undo.clear();
        st.planned_meta.clear();
        st.tx_active = false;
        st.dirty = false;
        Ok(())
    }

    /// The on-disk state of `slot_id` in `.meta` (for integrity checks), and whether `.vec`
    /// is long enough to hold it.
    pub fn slot_state(&self, slot_id: u32) -> Result<SlotState> {
        let mut meta = [0u8; META_RECORD_SIZE];
        self.meta_file
            .read_exact_at(&mut meta, (slot_id as u64) * (META_RECORD_SIZE as u64))?;
        let vec_end = (slot_id as u64 + 1) * (self.vector_byte_len() as u64);
        if self.vec_file.len()? < vec_end {
            return Ok(SlotState::Corrupt(format!("`.vec` ends before slot {slot_id}")));
        }
        Ok(match meta[6] {
            FLAG_ALIVE => SlotState::Alive(decode_entity_id_6(&meta[0..6])),
            FLAG_FREE => SlotState::Free(decode_free_next(&meta)),
            f => SlotState::Corrupt(format!("slot {slot_id} has flag {f}")),
        })
    }

    /// Reads the effective `.meta` record of `slot_id`, including uncommitted reused slots.
    fn read_meta(&self, slot_id: u32) -> Result<[u8; META_RECORD_SIZE]> {
        if let Some(rec) = self.state.lock().unwrap().pending_alive.get(&slot_id) {
            return Ok(*rec);
        }
        let mut meta = [0u8; META_RECORD_SIZE];
        self.meta_file
            .read_exact_at(&mut meta, (slot_id as u64) * (META_RECORD_SIZE as u64))?;
        Ok(meta)
    }

    /// Materializes the tensor at `slot_id` as a `Value`.
    pub fn read_value(&self, slot_id: u32) -> Result<Value> {
        let byte_len = self.vector_byte_len();
        let offset = (slot_id as u64) * (byte_len as u64);
        let mut raw = vec![0u8; byte_len];
        self.vec_file.read_exact_at(&mut raw, offset)?;

        match self.dtype {
            TensorDType::F32 => {
                let mut vals = Vec::with_capacity(self.dim as usize);
                bytes_to_f32_vec(&raw, &mut vals);
                Ok(Value::TensorF32(Arc::from(vals)))
            }
            TensorDType::F64 => {
                let mut vals = Vec::with_capacity(self.dim as usize);
                bytes_to_f64_vec(&raw, &mut vals);
                Ok(Value::TensorF64(Arc::from(vals)))
            }
        }
    }

    /// Computes exact element-wise equality between a stored `slot_id` and `target` without
    /// allocating an intermediate `Value`.
    pub fn equals_slot(&self, slot_id: u32, target: &Value) -> Result<bool> {
        match (self.dtype, target) {
            (TensorDType::F32, Value::TensorF32(expected)) if expected.len() == self.dim as usize => {
                let byte_len = self.vector_byte_len();
                let offset = (slot_id as u64) * (byte_len as u64);
                SCRATCH_BYTES.with(|sb| {
                    let mut buf = sb.borrow_mut();
                    buf.resize(byte_len, 0);
                    self.vec_file.read_exact_at(&mut buf, offset)?;
                    for (chunk, &exp) in buf.as_chunks::<4>().0.iter().zip(expected.iter()) {
                        let v = f32::from_le_bytes(*chunk);
                        if v != exp {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                })
            }
            (TensorDType::F64, Value::TensorF64(expected)) if expected.len() == self.dim as usize => {
                let byte_len = self.vector_byte_len();
                let offset = (slot_id as u64) * (byte_len as u64);
                SCRATCH_BYTES.with(|sb| {
                    let mut buf = sb.borrow_mut();
                    buf.resize(byte_len, 0);
                    self.vec_file.read_exact_at(&mut buf, offset)?;
                    for (chunk, &exp) in buf.as_chunks::<8>().0.iter().zip(expected.iter()) {
                        let v = f64::from_le_bytes(*chunk);
                        if v != exp {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                })
            }
            _ => Ok(false),
        }
    }

    /// Computes a distance / similarity metric between `query` and the stored vector at `slot_id`
    /// using thread-local reusable scratch buffers (zero heap allocations in steady state).
    pub fn distance_to_slot(
        &self,
        slot_id: u32,
        metric: DistanceMetric,
        query: &QueryTensor,
    ) -> Result<Option<f64>> {
        if query.dtype() != self.dtype || query.dim() != self.dim as usize {
            return Ok(None);
        }

        let norm = if metric.requires_norm() {
            if query.norm() == 0.0 {
                return Ok(None);
            }
            let meta = self.read_meta(slot_id)?;
            let Some((_, slot_norm)) = decode_meta_record(&meta) else {
                return Ok(None);
            };
            if slot_norm == 0.0 {
                return Ok(None);
            }
            slot_norm
        } else {
            0.0
        };

        let byte_len = self.vector_byte_len();
        let offset = (slot_id as u64) * (byte_len as u64);

        SCRATCH_BYTES.with(|sb| {
            let mut bytes_buf = sb.borrow_mut();
            bytes_buf.resize(byte_len, 0);
            self.vec_file.read_exact_at(&mut bytes_buf, offset)?;

            match query {
                QueryTensor::F32 {
                    values: q_vals,
                    norm: q_norm,
                } => SCRATCH_F32.with(|sf| {
                    let mut fbuf = sf.borrow_mut();
                    bytes_to_f32_vec(&bytes_buf, &mut fbuf);
                    Ok(compute_metric_f32(metric, q_vals, *q_norm, &fbuf, norm))
                }),
                QueryTensor::F64 {
                    values: q_vals,
                    norm: q_norm,
                } => SCRATCH_F64.with(|sd| {
                    let mut dbuf = sd.borrow_mut();
                    bytes_to_f64_vec(&bytes_buf, &mut dbuf);
                    Ok(compute_metric_f64(metric, q_vals, *q_norm, &dbuf, norm))
                }),
            }
        })
    }

    /// Performs a fast, contiguous, multi-threaded TopK scan directly over `.vec` and `.meta`,
    /// bypassing `BufferManager` and avoiding per-vector heap allocations.
    ///
    /// Collects entity IDs that currently have an ALIVE slot producing a non-NULL distance
    /// for `metric` (all ALIVE slots, excluding zero-norm vectors for cosine metrics).
    pub fn collect_valid_entity_ids(&self, metric: DistanceMetric) -> Result<Vec<u64>> {
        let (slot_count, deferred_frees, pending_alive) = {
            let st = self.state.lock().unwrap();
            (
                st.slot_count,
                st.deferred_frees.clone(),
                st.pending_alive.clone(),
            )
        };
        if slot_count == 0 {
            return Ok(Vec::new());
        }

        let meta_len = (slot_count as usize) * META_RECORD_SIZE;
        let mut meta_bytes = vec![0u8; meta_len];
        self.meta_file.read_exact_at(&mut meta_bytes, 0)?;
        for (slot, rec) in &pending_alive {
            let off = (*slot as usize) * META_RECORD_SIZE;
            meta_bytes[off..off + META_RECORD_SIZE].copy_from_slice(rec);
        }

        let mut ids = Vec::with_capacity(slot_count as usize);
        for s in 0..slot_count {
            if !deferred_frees.is_empty() && deferred_frees.contains(&s) {
                continue;
            }
            let off = (s as usize) * META_RECORD_SIZE;
            if let Some((eid, norm)) =
                decode_meta_record(&meta_bytes[off..off + META_RECORD_SIZE])
                && !(metric.requires_norm() && norm == 0.0)
            {
                ids.push(eid);
            }
        }
        Ok(ids)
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
        if top_n == 0 || query.dtype() != self.dtype || query.dim() != self.dim as usize {
            return Ok(Vec::new());
        }
        if metric.requires_norm() && query.norm() == 0.0 {
            return Ok(Vec::new());
        }

        let (slot_count, deferred_frees, pending_alive) = {
            let st = self.state.lock().unwrap();
            (
                st.slot_count,
                st.deferred_frees.clone(),
                st.pending_alive.clone(),
            )
        };
        if slot_count == 0 {
            return Ok(Vec::new());
        }

        // Read the compact `.meta` array once (16 bytes/slot -> 1.6 MB for 100K slots).
        let meta_len = (slot_count as usize) * META_RECORD_SIZE;
        let mut meta_bytes = vec![0u8; meta_len];
        self.meta_file.read_exact_at(&mut meta_bytes, 0)?;
        for (slot, rec) in &pending_alive {
            let off = (*slot as usize) * META_RECORD_SIZE;
            meta_bytes[off..off + META_RECORD_SIZE].copy_from_slice(rec);
        }

        #[cfg(not(target_arch = "wasm32"))]
        let num_threads = if slot_count < PARALLEL_SCAN_THRESHOLD {
            1
        } else {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .min(16)
        };
        #[cfg(target_arch = "wasm32")]
        let num_threads = 1usize;

        let stride = self.vector_byte_len();
        let slots_per_chunk = (SCAN_CHUNK_BYTES / stride).max(1) as u32;

        let scan_range = |start_slot: u32, end_slot: u32| -> Result<Vec<HeapItem>> {
            let mut heap: BinaryHeap<HeapItem> = BinaryHeap::with_capacity(top_n.min(1024) + 1);
            let mut raw_chunk = Vec::new();
            let mut f32_buf = Vec::new();
            let mut f64_buf = Vec::new();

            let mut cur = start_slot;
            while cur < end_slot {
                let chunk_end = (cur + slots_per_chunk).min(end_slot);
                let chunk_slots = (chunk_end - cur) as usize;

                // Quick check: skip disk read if no slot in this chunk is alive & matches filter
                let mut any_match = false;
                for s in cur..chunk_end {
                    if !deferred_frees.is_empty() && deferred_frees.contains(&s) {
                        continue;
                    }
                    let m_off = (s as usize) * META_RECORD_SIZE;
                    if let Some((eid, norm)) =
                        decode_meta_record(&meta_bytes[m_off..m_off + META_RECORD_SIZE])
                    {
                        if metric.requires_norm() && norm == 0.0 {
                            continue;
                        }
                        if entity_filter(eid) {
                            any_match = true;
                            break;
                        }
                    }
                }

                if !any_match {
                    cur = chunk_end;
                    continue;
                }

                let chunk_bytes = chunk_slots * stride;
                raw_chunk.resize(chunk_bytes, 0);
                self.vec_file
                    .read_exact_at(&mut raw_chunk, (cur as u64) * (stride as u64))?;

                for idx in 0..chunk_slots {
                    let s = cur + idx as u32;
                    if !deferred_frees.is_empty() && deferred_frees.contains(&s) {
                        continue;
                    }
                    let m_off = (s as usize) * META_RECORD_SIZE;
                    let Some((eid, norm)) =
                        decode_meta_record(&meta_bytes[m_off..m_off + META_RECORD_SIZE])
                    else {
                        continue;
                    };
                    if metric.requires_norm() && norm == 0.0 {
                        continue;
                    }
                    if !entity_filter(eid) {
                        continue;
                    }

                    let v_slice = &raw_chunk[idx * stride..(idx + 1) * stride];
                    let score_opt = match query {
                        QueryTensor::F32 {
                            values: q_vals,
                            norm: q_norm,
                        } => {
                            bytes_to_f32_vec(v_slice, &mut f32_buf);
                            compute_metric_f32(metric, q_vals, *q_norm, &f32_buf, norm)
                        }
                        QueryTensor::F64 {
                            values: q_vals,
                            norm: q_norm,
                        } => {
                            bytes_to_f64_vec(v_slice, &mut f64_buf);
                            compute_metric_f64(metric, q_vals, *q_norm, &f64_buf, norm)
                        }
                    };

                    if let Some(score) = score_opt {
                        let item = HeapItem {
                            score,
                            entity_id: eid,
                            ascending,
                        };
                        if heap.len() < top_n {
                            heap.push(item);
                        } else if let Some(&worst) = heap.peek()
                            && item < worst
                        {
                            heap.pop();
                            heap.push(item);
                        }
                    }
                }

                cur = chunk_end;
            }

            Ok(heap.into_vec())
        };

        let mut merged: BinaryHeap<HeapItem> = BinaryHeap::with_capacity(top_n.min(1024) + 1);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = num_threads;
            for item in scan_range(0, slot_count)? {
                merged.push(item);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if num_threads <= 1 {
            for item in scan_range(0, slot_count)? {
                merged.push(item);
            }
        } else {
            let slots_per_thread = (slot_count as usize).div_ceil(num_threads) as u32;
            let partial_results: Vec<Result<Vec<HeapItem>>> = std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(num_threads);
                for t in 0..num_threads {
                    let start = (t as u32).saturating_mul(slots_per_thread);
                    if start >= slot_count {
                        break;
                    }
                    let end = start.saturating_add(slots_per_thread).min(slot_count);
                    let scan_ref = &scan_range;
                    handles.push(scope.spawn(move || scan_ref(start, end)));
                }
                handles
                    .into_iter()
                    .map(|h| h.join().expect("tensor scan worker panicked"))
                    .collect()
            });

            for res in partial_results {
                for item in res? {
                    if merged.len() < top_n {
                        merged.push(item);
                    } else if let Some(&worst) = merged.peek()
                        && item < worst
                    {
                        merged.pop();
                        merged.push(item);
                    }
                }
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

/// Manages all open sidecar `TensorFileStore`s for a single `GraphCatalog`.
#[derive(Debug)]
pub struct TensorStoreManager {
    vfs: Vfs,
    graph_dir: PathBuf,
    read_only: bool,
    stores: RwLock<HashMap<(u32, bool), Arc<TensorFileStore>>>,
    tx_active: Mutex<bool>,
}

impl TensorStoreManager {
    pub fn new(vfs: Vfs, graph_dir: PathBuf, read_only: bool) -> Self {
        Self {
            vfs,
            graph_dir,
            read_only,
            stores: RwLock::new(HashMap::new()),
            tx_active: Mutex::new(false),
        }
    }

    pub fn graph_dir(&self) -> &Path {
        &self.graph_dir
    }

    /// Opens existing sidecar stores declared in `stats` and truncates any uncommitted tail
    /// leftover from a prior crash.
    pub fn sync_from_stats(&self, stats: &CatalogStats) -> Result<()> {
        let mut map = write_recover(&self.stores);
        map.clear();

        for meta in stats.tensor_keys.values() {
            let node_vec = tensor_vec_path(&self.graph_dir, meta.key_id, false);
            if meta.node_slot_count > 0 || self.vfs.exists(&node_vec) {
                let store = TensorFileStore::open_or_create_on(
                    &self.vfs,
                    &self.graph_dir,
                    meta.key_id,
                    false,
                    meta.dtype,
                    meta.dim,
                    meta.node_slot_count,
                    meta.node_free_head,
                    self.read_only,
                )?;
                map.insert((meta.key_id, false), Arc::new(store));
            }
            let edge_vec = tensor_vec_path(&self.graph_dir, meta.key_id, true);
            if meta.edge_slot_count > 0 || self.vfs.exists(&edge_vec) {
                let store = TensorFileStore::open_or_create_on(
                    &self.vfs,
                    &self.graph_dir,
                    meta.key_id,
                    true,
                    meta.dtype,
                    meta.dim,
                    meta.edge_slot_count,
                    meta.edge_free_head,
                    self.read_only,
                )?;
                map.insert((meta.key_id, true), Arc::new(store));
            }
        }
        Ok(())
    }

    /// Returns an already-open store for `(key_id, is_edge)` if one exists.
    pub fn get_store(&self, key_id: u32, is_edge: bool) -> Option<Arc<TensorFileStore>> {
        self.stores.read().unwrap().get(&(key_id, is_edge)).cloned()
    }

    /// Gets or lazily opens/creates the sidecar store for `(key_id, is_edge)`.
    pub fn get_or_open_store(
        &self,
        meta: TensorKeyMeta,
        is_edge: bool,
    ) -> Result<Arc<TensorFileStore>> {
        if let Some(existing) = self.get_store(meta.key_id, is_edge) {
            return Ok(existing);
        }

        let mut map = self.stores.write().unwrap();
        if let Some(existing) = map.get(&(meta.key_id, is_edge)) {
            return Ok(existing.clone());
        }

        let (slot_count, free_head) = if is_edge {
            (meta.edge_slot_count, meta.edge_free_head)
        } else {
            (meta.node_slot_count, meta.node_free_head)
        };

        let store = Arc::new(TensorFileStore::open_or_create_on(
            &self.vfs,
            &self.graph_dir,
            meta.key_id,
            is_edge,
            meta.dtype,
            meta.dim,
            slot_count,
            free_head,
            self.read_only,
        )?);
        if *self.tx_active.lock().unwrap() {
            store.begin_tx();
        }
        map.insert((meta.key_id, is_edge), store.clone());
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

    /// Prepares all open tensor stores for atomic commit: applies deferred frees, syncs `.vec`/`.meta`
    /// to disk, and updates `stats.tensor_keys` with the new slot counts and free heads.
    pub fn prepare_commit(
        &self,
        stats: &mut CatalogStats,
        log: &mut dyn FnMut(SidecarUndo) -> Result<()>,
    ) -> Result<()> {
        let map = self.stores.read().unwrap();
        for (&(key_id, is_edge), store) in map.iter() {
            let (slot_count, free_head) = store.prepare_commit(log)?;
            if let Some(meta) = stats.tensor_keys.get_mut(&key_id) {
                if is_edge {
                    meta.edge_slot_count = slot_count;
                    meta.edge_free_head = free_head;
                } else {
                    meta.node_slot_count = slot_count;
                    meta.node_free_head = free_head;
                }
            }
        }
        Ok(())
    }

    /// Updates `stats.tensor_keys` headers from open stores (for non-transactional flushes).
    pub fn sync_headers_to_stats(&self, stats: &mut CatalogStats) {
        let map = self.stores.read().unwrap();
        for (&(key_id, is_edge), store) in map.iter() {
            let (slot_count, free_head) = store.current_header();
            if let Some(meta) = stats.tensor_keys.get_mut(&key_id) {
                if is_edge {
                    meta.edge_slot_count = slot_count;
                    meta.edge_free_head = free_head;
                } else {
                    meta.node_slot_count = slot_count;
                    meta.node_free_head = free_head;
                }
            }
        }
    }

    /// Writes and syncs every store's planned `.meta` changes ([`TensorFileStore::apply_commit`])
    /// and makes newly created sidecar files' directory entries durable. Runs after the `.db`
    /// journal is synced and before the commit point.
    pub fn apply_commit(&self) -> Result<()> {
        let map = self.stores.read().unwrap();
        let mut created = false;
        for store in map.values() {
            created |= store.apply_commit()?;
        }
        if created {
            // Defensive: the commit point's own directory sync (after deleting the journal,
            // which lives in the same directory) also makes these entries durable. This keeps
            // that true if sidecars ever move. It costs one sync, only on commits that create
            // a tensor key.
            self.vfs.sync_dir(&self.graph_dir)?;
        }
        Ok(())
    }

    /// Finalizes commit after `.db` has atomically committed.
    pub fn finish_commit(&self) {
        let map = self.stores.read().unwrap();
        for store in map.values() {
            store.finish_commit();
        }
        *self.tx_active.lock().unwrap() = false;
    }

    /// Rolls back all open tensor stores to the state persisted in `fresh_stats` (after `.db` rollback),
    /// removing any sidecar files created solely inside the rolled-back transaction.
    pub fn rollback_from_stats(&self, fresh_stats: &CatalogStats) -> Result<()> {
        let mut map = write_recover(&self.stores);
        let mut to_remove_files: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut keep_keys: Vec<(u32, bool)> = Vec::new();

        for (&(key_id, is_edge), store) in map.iter() {
            if let Some(meta) = fresh_stats.tensor_keys.get(&key_id) {
                let (committed_count, committed_free) = if is_edge {
                    (meta.edge_slot_count, meta.edge_free_head)
                } else {
                    (meta.node_slot_count, meta.node_free_head)
                };
                store.rollback_to(committed_count, committed_free)?;
                if committed_count == 0 {
                    to_remove_files.push((store.vec_path.clone(), store.meta_path.clone()));
                } else {
                    keep_keys.push((key_id, is_edge));
                }
            } else {
                store.rollback_to(0, NO_FREE_TENSOR_SLOT)?;
                to_remove_files.push((store.vec_path.clone(), store.meta_path.clone()));
            }
        }

        let keep_set: HashSet<(u32, bool)> = keep_keys.into_iter().collect();
        map.retain(|k, _| keep_set.contains(k));
        drop(map);

        if !self.read_only {
            for (vp, mp) in to_remove_files {
                let _ = self.vfs.remove_file(&vp);
                let _ = self.vfs.remove_file(&mp);
            }
        }

        *lock_recover(&self.tx_active) = false;
        Ok(())
    }
}
