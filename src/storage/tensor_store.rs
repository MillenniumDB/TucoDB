use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, RwLock};

use crate::catalog::stats::{CatalogStats, NO_FREE_TENSOR_SLOT, TensorTypeMeta};
use crate::catalog::tensor::{
    DistanceMetric, QueryTensor, Tensor, TensorDType, TensorElement, TensorSlice, TensorType, compute_metric,
};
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

/// How much of `.vec` a scan worker reads at a time.
const SCAN_CHUNK_BYTES: usize = 1024 * 1024;

/// Minimum slot count before spawning worker threads for parallel scanning.
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_SCAN_THRESHOLD: u32 = 2048;

thread_local! {
    /// Reused by single-vector reads, one per datatype.
    static SCRATCH_F32: RefCell<ElementBuf> = const { RefCell::new(ElementBuf::F32(Vec::new())) };
    static SCRATCH_F64: RefCell<ElementBuf> = const { RefCell::new(ElementBuf::F64(Vec::new())) };
}

/// Tensor elements read from a `.vec` file.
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

    /// The `idx`-th tensor of `dim` elements.
    #[inline]
    fn tensor(&self, idx: usize, dim: usize) -> TensorSlice<'_> {
        match self {
            Self::F32(v) => TensorSlice::F32(&v[idx * dim..(idx + 1) * dim]),
            Self::F64(v) => TensorSlice::F64(&v[idx * dim..(idx + 1) * dim]),
        }
    }
}

fn sidecar_path(graph_dir: &Path, key_id: u32, ty: TensorType, is_edge: bool, ext: &str) -> PathBuf {
    let kind = if is_edge { "edge" } else { "node" };
    graph_dir.join(format!("tensor_k{key_id}_{}_{kind}.{ext}", ty.file_tag()))
}

/// Returns the `.vec` sidecar path for `(key_id, ty, is_edge)` inside `graph_dir`.
pub fn tensor_vec_path(graph_dir: &Path, key_id: u32, ty: TensorType, is_edge: bool) -> PathBuf {
    sidecar_path(graph_dir, key_id, ty, is_edge, "vec")
}

/// Returns the `.meta` sidecar path for `(key_id, ty, is_edge)` inside `graph_dir`.
pub fn tensor_meta_path(graph_dir: &Path, key_id: u32, ty: TensorType, is_edge: bool) -> PathBuf {
    sidecar_path(graph_dir, key_id, ty, is_edge, "meta")
}

/// Whether `file_name` is a tensor sidecar (`tensor_k<id>_<type>_<node|edge>.<vec|meta>`), or one
/// of the old tensor format, which had no `<type>`.
pub fn is_tensor_sidecar_name(file_name: &str) -> bool {
    let is_number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let Some((key_id, mut rest)) = file_name
        .strip_prefix("tensor_k")
        .and_then(|r| r.split_once('_'))
    else {
        return false;
    };
    if let Some((ty, r)) = rest.split_once('_') {
        if !ty.split_once('x').is_some_and(|(dtype, dim)| !dtype.is_empty() && is_number(dim)) {
            return false;
        }
        rest = r;
    }
    is_number(key_id) && matches!(rest, "node.vec" | "node.meta" | "edge.vec" | "edge.meta")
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

/// Sidecar `.vec` + `.meta` storage for one `(key_id, ty, is_edge)` tensor collection.
#[derive(Debug)]
pub struct TensorFileStore {
    pub key_id: u32,
    pub is_edge: bool,
    pub dtype: TensorDType,
    pub dim: u32,
    pub vec_path: PathBuf,
    pub meta_path: PathBuf,
    vfs: Vfs,
    /// `vec_path`, independent of the working directory: scan workers open it again.
    vec_reopen_path: PathBuf,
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
    pub fn open_or_create(
        graph_dir: &Path,
        meta: &TensorTypeMeta,
        is_edge: bool,
        read_only: bool,
    ) -> Result<Self> {
        Self::open_or_create_on(&Vfs::Os, graph_dir, meta, is_edge, read_only)
    }

    /// Opens (creating if missing, unless `read_only`) the node or edge `.vec` and `.meta`
    /// sidecars of `meta` in `graph_dir` on `vfs`.
    pub fn open_or_create_on(
        vfs: &Vfs,
        graph_dir: &Path,
        meta: &TensorTypeMeta,
        is_edge: bool,
        read_only: bool,
    ) -> Result<Self> {
        let &TensorTypeMeta { key_id, ty, .. } = meta;
        let TensorType { dtype, dim } = ty;
        let (slot_count, free_head) = meta.slots(is_edge);
        let vec_path = tensor_vec_path(graph_dir, key_id, ty, is_edge);
        let meta_path = tensor_meta_path(graph_dir, key_id, ty, is_edge);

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
            vfs: vfs.clone(),
            vec_reopen_path: match vfs {
                #[cfg(feature = "os-fs")]
                Vfs::Os => std::path::absolute(&vec_path)?,
                _ => vec_path.clone(),
            },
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

    /// Writes a validated tensor into an available (or appended) slot and returns
    /// `(slot_id, hash32)`. A tensor it replaces is freed separately, with [`Self::free_slot`] on
    /// the store that holds it, which may be another one.
    pub fn put_tensor(
        &self,
        entity_id: u64,
        tensor: &Tensor,
    ) -> Result<(u32, u32)> {
        if self.read_only {
            return Err(DatabaseError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Cannot write tensors to a read-only database",
            )));
        }

        if tensor.tensor_type() != TensorType::new(self.dtype, self.dim) {
            return Err(DatabaseError::SchemaError(format!(
                "Tensor value does not match store schema (expected {}[{}])",
                self.dtype, self.dim
            )));
        }
        let tensor = tensor.as_slice();
        let (raw_bytes, norm, h32) = (tensor.to_bytes(), tensor.norm(), tensor.hash32());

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

    /// Calls `f` with the tensor at `slot_id`, read into a buffer that is reused between calls.
    fn with_tensor<R>(&self, slot_id: u32, f: impl FnOnce(TensorSlice) -> R) -> Result<R> {
        let scratch = match self.dtype {
            TensorDType::F32 => &SCRATCH_F32,
            TensorDType::F64 => &SCRATCH_F64,
        };
        scratch.with_borrow_mut(|buf| {
            let dim = self.dim as usize;
            buf.read(&self.vec_file, dim, (slot_id as u64) * (self.vector_byte_len() as u64))?;
            Ok(f(buf.tensor(0, dim)))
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

        self.with_tensor(slot_id, |tensor| {
            compute_metric(metric, query.as_slice(), query.norm(), tensor, norm)
        })
    }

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
        if top_n == 0 || query.dim() != self.dim as usize {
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

        let dim = self.dim as usize;
        let stride = self.vector_byte_len();
        let slots_per_chunk = (SCAN_CHUNK_BYTES / stride).max(1) as u32;
        let num_threads = num_threads.min(slot_count.div_ceil(slots_per_chunk) as usize);

        // `(entity, norm)` of a slot that can be in the result.
        let candidate = |slot: u32| -> Option<(u64, f64)> {
            if !deferred_frees.is_empty() && deferred_frees.contains(&slot) {
                return None;
            }
            let off = (slot as usize) * META_RECORD_SIZE;
            let (eid, norm) = decode_meta_record(&meta_bytes[off..off + META_RECORD_SIZE])?;
            ((norm != 0.0 || !metric.requires_norm()) && entity_filter(eid)).then_some((eid, norm))
        };

        // Workers take the next chunk when they finish one, so that a slow one delays nobody.
        let next_chunk = AtomicU32::new(0);
        let worker = || -> Result<Vec<HeapItem>> {
            // Reads through one handle can wait for each other (they do on Windows), so each worker
            // opens its own. If that fails, the shared one works too.
            let own_file = (num_threads > 1)
                .then(|| self.vfs.open(&self.vec_reopen_path, OpenMode::Read).ok())
                .flatten();
            let file = own_file.as_ref().unwrap_or(&self.vec_file);
            let mut heap: BinaryHeap<HeapItem> = BinaryHeap::with_capacity(top_n.min(1024) + 1);
            let mut buf = ElementBuf::new(self.dtype);

            loop {
                let chunk = next_chunk.fetch_add(1, AtomicOrdering::Relaxed);
                let Some(start) = chunk.checked_mul(slots_per_chunk).filter(|&s| s < slot_count)
                else {
                    break;
                };
                let end = start.saturating_add(slots_per_chunk).min(slot_count);
                // Skip the read if no slot of the chunk is alive and matches the filter.
                let Some(first) = (start..end).find(|&s| candidate(s).is_some()) else {
                    continue;
                };
                buf.read(file, (end - first) as usize * dim, (first as u64) * (stride as u64))?;

                for slot in first..end {
                    let Some((entity_id, norm)) = candidate(slot) else {
                        continue;
                    };
                    let tensor = buf.tensor((slot - first) as usize, dim);

                    if let Some(score) =
                        compute_metric(metric, query.as_slice(), query.norm(), tensor, norm)
                    {
                        push_bounded(&mut heap, HeapItem { score, entity_id, ascending }, top_n);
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

/// [`TensorFileStore::parallel_top_k_scan`] over several stores: the ones of a key with the
/// dimension of the query, which hold different datatypes.
pub fn top_k_scan(
    stores: &[Arc<TensorFileStore>],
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
        let item = |&(score, entity_id): &(f64, u64)| HeapItem { score, entity_id, ascending };
        hits.sort_by_key(item);
        hits.truncate(top_n);
    }
    Ok(hits)
}

/// Manages all open sidecar `TensorFileStore`s for a single `GraphCatalog`.
#[derive(Debug)]
pub struct TensorStoreManager {
    vfs: Vfs,
    graph_dir: PathBuf,
    read_only: bool,
    /// By `(key_id, ty, is_edge)`.
    stores: RwLock<HashMap<(u32, TensorType, bool), Arc<TensorFileStore>>>,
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

        for meta in stats.tensor_types.values() {
            let (key_id, ty) = (meta.key_id, meta.ty);
            for is_edge in [false, true] {
                let vec_path = tensor_vec_path(&self.graph_dir, key_id, ty, is_edge);
                if meta.slots(is_edge).0 > 0 || self.vfs.exists(&vec_path) {
                    let store = TensorFileStore::open_or_create_on(
                        &self.vfs,
                        &self.graph_dir,
                        meta,
                        is_edge,
                        self.read_only,
                    )?;
                    map.insert((key_id, ty, is_edge), Arc::new(store));
                }
            }
        }
        Ok(())
    }

    /// Returns an already-open store for `(key_id, ty, is_edge)` if one exists.
    pub fn get_store(&self, key_id: u32, ty: TensorType, is_edge: bool) -> Option<Arc<TensorFileStore>> {
        self.stores.read().unwrap().get(&(key_id, ty, is_edge)).cloned()
    }

    /// Gets or lazily opens/creates the node or edge sidecar store of `meta`.
    pub fn get_or_open_store(
        &self,
        meta: &TensorTypeMeta,
        is_edge: bool,
    ) -> Result<Arc<TensorFileStore>> {
        let id = (meta.key_id, meta.ty, is_edge);
        if let Some(existing) = self.get_store(id.0, id.1, id.2) {
            return Ok(existing);
        }

        let mut map = self.stores.write().unwrap();
        if let Some(existing) = map.get(&id) {
            return Ok(existing.clone());
        }

        let store = Arc::new(TensorFileStore::open_or_create_on(
            &self.vfs,
            &self.graph_dir,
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

    /// Prepares all open tensor stores for atomic commit: applies deferred frees, syncs `.vec`/`.meta`
    /// to disk, and updates `stats.tensor_types` with the new slot counts and free heads.
    pub fn prepare_commit(
        &self,
        stats: &mut CatalogStats,
        log: &mut dyn FnMut(SidecarUndo) -> Result<()>,
    ) -> Result<()> {
        let map = self.stores.read().unwrap();
        for (&(key_id, ty, is_edge), store) in map.iter() {
            let slots = store.prepare_commit(log)?;
            if let Some(meta) = stats.tensor_types.get_mut(key_id, ty) {
                meta.set_slots(is_edge, slots);
            }
        }
        Ok(())
    }

    /// Updates `stats.tensor_types` headers from open stores (for non-transactional flushes).
    pub fn sync_headers_to_stats(&self, stats: &mut CatalogStats) {
        let map = self.stores.read().unwrap();
        for (&(key_id, ty, is_edge), store) in map.iter() {
            if let Some(meta) = stats.tensor_types.get_mut(key_id, ty) {
                meta.set_slots(is_edge, store.current_header());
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
        let mut keep: HashSet<(u32, TensorType, bool)> = HashSet::new();

        for (&(key_id, ty, is_edge), store) in map.iter() {
            let (committed_count, committed_free) = fresh_stats
                .tensor_types
                .get(key_id, ty)
                .map_or((0, NO_FREE_TENSOR_SLOT), |meta| meta.slots(is_edge));
            store.rollback_to(committed_count, committed_free)?;
            if committed_count == 0 {
                to_remove_files.push((store.vec_path.clone(), store.meta_path.clone()));
            } else {
                keep.insert((key_id, ty, is_edge));
            }
        }

        map.retain(|k, _| keep.contains(k));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_names() {
        for ty in [TensorType::new(TensorDType::F32, 3), TensorType::new(TensorDType::F64, 65_536)] {
            for is_edge in [false, true] {
                for path in [
                    tensor_vec_path(Path::new("g"), 12, ty, is_edge),
                    tensor_meta_path(Path::new("g"), 12, ty, is_edge),
                ] {
                    let name = path.file_name().unwrap().to_str().unwrap().to_string();
                    assert!(is_tensor_sidecar_name(&name), "{name}");
                }
            }
        }
        let f32x3 = TensorType::new(TensorDType::F32, 3);
        assert_eq!(tensor_vec_path(Path::new(""), 5, f32x3, false), Path::new("tensor_k5_f32x3_node.vec"));
        assert!(is_tensor_sidecar_name("tensor_k5_node.vec"), "old format");
        for name in ["tensor_k5_f32_node.vec", "tensor_k5_x3_node.vec", "tensor_k5_f32x_node.vec", "tensor_k_f32x3_node.vec", "tensor_k5_f32x3.vec", "tensor_k5_f32x3_node.txt"] {
            assert!(!is_tensor_sidecar_name(name), "{name}");
        }
    }
}
