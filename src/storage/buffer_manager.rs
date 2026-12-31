use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, RwLockReadGuard};

use crate::catalog::header::{OFFSET_GC_PAGE, read_u32, write_u32};
use crate::error::{DatabaseError, Result};
use crate::storage::file::FileLockError;
use crate::storage::journal::{
    ActiveJournal, CommitOutcome, journal_path_for, read_commit_record, recover_journal_file,
    settle_commit_record, write_commit_record,
};
use crate::storage::lock::{lock_recover, read_recover, write_recover};
use crate::storage::page::{PAGE_SIZE, PageGuard, PageId};
use crate::storage::vfs::{DbFile, OpenMode, Vfs};

pub const DEFAULT_PAGE_POOL_SIZE_BYTES: usize = 1024 * 1024 * 1024; // 1 GB
/// Default buffer pool size tailored for embedded Rust, Python, and JS/TS usage
/// (64 MB on native targets, 8 MB on `wasm32` where linear memory is tighter).
#[cfg(not(target_arch = "wasm32"))]
pub const DEFAULT_EMBEDDED_BUFFER_POOL_BYTES: usize = 64 * 1024 * 1024; // 64 MB
#[cfg(target_arch = "wasm32")]
pub const DEFAULT_EMBEDDED_BUFFER_POOL_BYTES: usize = 8 * 1024 * 1024; // 8 MB

/// Maximum number of extra dirty frames written back by an eviction that had to sync the
/// rollback journal (see `write_back_ahead_locked`); also limited to a quarter of the pool.
/// Measured on a 1024-frame pool: 16 -> 64 -> 256 cut a bulk delete from 0.93 to 0.54 to
/// 0.48 s (5.7 s without write-back); larger batches hold the state lock longer for little gain.
const EVICTION_FLUSH_BATCH: usize = 256;
pub const SCRAP_BUFFER_SIZE: usize = 1024 * 1024; // 1 MB

/// Snapshot of buffer pool I/O and cache activity counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BufferPoolStats {
    pub page_hits: u64,
    pub page_misses: u64,
    pub evictions: u64,
    pub dirty_flushes: u64,
}

impl BufferPoolStats {
    pub fn total_accesses(&self) -> u64 {
        self.page_hits + self.page_misses
    }

    pub fn hit_rate(&self) -> Option<f64> {
        let total = self.total_accesses();
        if total == 0 {
            None
        } else {
            Some((self.page_hits as f64 / total as f64) * 100.0)
        }
    }

    pub fn bytes_read(&self) -> u64 {
        self.page_misses * PAGE_SIZE as u64
    }

    pub fn delta(after: Self, before: Self) -> Self {
        Self {
            page_hits: after.page_hits.saturating_sub(before.page_hits),
            page_misses: after.page_misses.saturating_sub(before.page_misses),
            evictions: after.evictions.saturating_sub(before.evictions),
            dirty_flushes: after.dirty_flushes.saturating_sub(before.dirty_flushes),
        }
    }
}

pub(crate) struct Frame {
    pub(crate) index: usize,
    pub(crate) data: RwLock<[u8; PAGE_SIZE]>,
    pub(crate) pins: AtomicU32,
    pub(crate) second_chance: AtomicBool,
    pub(crate) dirty: AtomicBool,
    pub(crate) page_id: RwLock<PageId>,
}

impl Frame {
    fn new(index: usize) -> Self {
        Self {
            index,
            data: RwLock::new([0u8; PAGE_SIZE]),
            pins: AtomicU32::new(0),
            second_chance: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            page_id: RwLock::new(PageId::unassigned()),
        }
    }
}

/// Fast non-cryptographic hasher specialized for 8-byte `PageId` keys.
#[derive(Default, Clone, Copy)]
struct PageIdBuildHasher;

struct PageIdHasher(u64);

impl BuildHasher for PageIdBuildHasher {
    type Hasher = PageIdHasher;

    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        PageIdHasher(0)
    }
}

impl Hasher for PageIdHasher {
    #[inline]
    fn finish(&self) -> u64 {
        let mut z = self.0.wrapping_mul(0x9e3779b97f4a7c15);
        z ^= z >> 30;
        z = z.wrapping_mul(0xbf58476d1ce4e5b9);
        z ^ (z >> 31)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.rotate_left(5) ^ (b as u64);
        }
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0 << 32) | (i as u64);
    }
}

struct BufferManagerState {
    clock: usize,
    page_map: HashMap<PageId, usize, PageIdBuildHasher>,
    /// Cached frame indices currently owned by each `graph_id` (enables O(graph_pages) unregister,
    /// rollback, poison, and torn-page checks instead of O(pool_size) scans).
    frames_by_graph: Vec<HashSet<usize>>,
    db_page_counts: Vec<Option<u32>>,
    /// Per graph: why it is poisoned (a rollback failed), if it is. See [`BufferManager::poison`].
    poisoned: Vec<Option<String>>,
    /// Recycled `graph_id` slots released by [`BufferManager::unregister_graph`].
    free_graph_ids: Vec<u32>,
}

#[inline]
fn check_poison(state: &BufferManagerState, graph_id: u32) -> Result<()> {
    match state.poisoned.get(graph_id as usize) {
        Some(Some(cause)) => Err(DatabaseError::NeedsRecovery(cause.clone())),
        _ => Ok(()),
    }
}

struct FileEntry {
    file: DbFile,
    path: PathBuf,
    read_only: bool,
}

pub struct BufferManager {
    /// The file system every graph file and journal is opened on.
    vfs: Vfs,
    page_pool_size: usize,
    /// Lazily allocated 4 KB frames so opening a database with a large configured pool cap
    /// does not immediately commit all frame memory upfront (critical on `wasm32`).
    frames: Box<[OnceLock<Arc<Frame>>]>,
    state: Mutex<BufferManagerState>,
    /// Per-graph set of frame indices currently marked dirty (leaf lock: never acquires any other
    /// lock). Keeps `flush_graph` and `has_dirty_pages` O(dirty) instead of O(pool_size).
    dirty_frames: Mutex<Vec<HashSet<usize>>>,
    files: RwLock<Vec<Option<FileEntry>>>,
    journals: Mutex<HashMap<u32, ActiveJournal>>,
    free_list_graphs: RwLock<HashSet<u32>>,
    gc_lock: Mutex<()>,
    /// Graphs whose `.db` ends with a commit record (S10, [`CommitOutcome::Unsettled`]). It
    /// must be removed, after a successful directory sync, before anything else is written.
    unsettled: Mutex<HashSet<u32>>,
    page_hits: AtomicU64,
    page_misses: AtomicU64,
    evictions: AtomicU64,
    dirty_flushes: AtomicU64,
}

impl std::fmt::Debug for BufferManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BufferManager")
            .field("page_pool_size", &self.page_pool_size)
            .finish()
    }
}

impl BufferManager {
    /// Creates a new BufferManager with the specified buffer pool size in bytes.
    pub fn new(pool_size_bytes: usize) -> Result<Arc<Self>> {
        Self::new_with_vfs(pool_size_bytes, Vfs::default())
    }

    /// Creates a new BufferManager of `pool_size_bytes` whose files live on `vfs`.
    pub fn new_with_vfs(pool_size_bytes: usize, vfs: Vfs) -> Result<Arc<Self>> {
        let num_pages = pool_size_bytes / PAGE_SIZE;
        Self::with_page_count_and_vfs(num_pages.max(1), vfs)
    }

    /// Creates a new BufferManager with a specific number of page frames.
    pub fn with_page_count(num_pages: usize) -> Result<Arc<Self>> {
        Self::with_page_count_and_vfs(num_pages, Vfs::default())
    }

    /// Creates a new BufferManager with a specific number of page frames on `vfs`.
    pub fn with_page_count_and_vfs(num_pages: usize, vfs: Vfs) -> Result<Arc<Self>> {
        let frames: Box<[OnceLock<Arc<Frame>>]> = (0..num_pages).map(|_| OnceLock::new()).collect();

        Ok(Arc::new(Self {
            vfs,
            page_pool_size: num_pages,
            frames,
            state: Mutex::new(BufferManagerState {
                clock: 0,
                page_map: HashMap::with_capacity_and_hasher(num_pages.min(256), PageIdBuildHasher),
                frames_by_graph: Vec::new(),
                db_page_counts: Vec::new(),
                poisoned: Vec::new(),
                free_graph_ids: Vec::new(),
            }),
            dirty_frames: Mutex::new(Vec::new()),
            files: RwLock::new(Vec::new()),
            journals: Mutex::new(HashMap::new()),
            free_list_graphs: RwLock::new(HashSet::new()),
            gc_lock: Mutex::new(()),
            unsettled: Mutex::new(HashSet::new()),
            page_hits: AtomicU64::new(0),
            page_misses: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
            dirty_flushes: AtomicU64::new(0),
        }))
    }

    #[inline]
    fn frame(&self, frame_idx: usize) -> &Arc<Frame> {
        self.frames[frame_idx]
            .get()
            .expect("buffer frame accessed before initialization")
    }

    #[inline]
    fn frame_or_init(&self, frame_idx: usize) -> &Arc<Frame> {
        self.frames[frame_idx].get_or_init(|| Arc::new(Frame::new(frame_idx)))
    }

    /// Records `frame_idx` in `graph_id`'s dirty-frame set (leaf lock).
    #[inline]
    pub(crate) fn mark_frame_dirty(&self, graph_id: u32, frame_idx: usize) {
        let mut dirty = lock_recover(&self.dirty_frames);
        if let Some(set) = dirty.get_mut(graph_id as usize) {
            set.insert(frame_idx);
        }
    }

    /// Removes `frame_idx` from `graph_id`'s dirty-frame set if the frame is still clean.
    #[inline]
    fn clear_frame_dirty_if_clean(&self, graph_id: u32, frame_idx: usize) {
        let mut dirty = lock_recover(&self.dirty_frames);
        if !self.frame(frame_idx).dirty.load(Ordering::SeqCst)
            && let Some(set) = dirty.get_mut(graph_id as usize)
        {
            set.remove(&frame_idx);
        }
    }

    /// Returns `true` if `graph_id` currently has any dirty frames cached in memory.
    pub fn has_dirty_pages(&self, graph_id: u32) -> bool {
        let dirty = lock_recover(&self.dirty_frames);
        dirty
            .get(graph_id as usize)
            .is_some_and(|set| !set.is_empty())
    }

    /// Returns a snapshot of cumulative buffer pool I/O counters.
    pub fn stats(&self) -> BufferPoolStats {
        BufferPoolStats {
            page_hits: self.page_hits.load(Ordering::Relaxed),
            page_misses: self.page_misses.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
            dirty_flushes: self.dirty_flushes.load(Ordering::Relaxed),
        }
    }

    /// Returns the number of frames in the pool.
    /// The file system this buffer manager's files live on.
    pub fn vfs(&self) -> &Vfs {
        &self.vfs
    }

    pub fn page_pool_size(&self) -> usize {
        self.page_pool_size
    }

    /// Returns the main database file path registered for `graph_id`.
    pub fn graph_path(&self, graph_id: u32) -> Result<PathBuf> {
        let files = read_recover(&self.files);
        let entry = files
            .get(graph_id as usize)
            .and_then(Option::as_ref)
            .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
        Ok(entry.path.clone())
    }

    /// Returns the graph directory containing the main database file and sibling files.
    pub fn graph_dir(&self, graph_id: u32) -> Result<PathBuf> {
        let path = self.graph_path(graph_id)?;
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        Ok(dir)
    }

    /// Returns whether `graph_id` was registered in read-only mode.
    pub fn is_read_only(&self, graph_id: u32) -> Result<bool> {
        let files = read_recover(&self.files);
        let entry = files
            .get(graph_id as usize)
            .and_then(Option::as_ref)
            .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
        Ok(entry.read_only)
    }

    /// Returns the number of currently registered graphs in this buffer manager.
    pub fn active_graph_count(&self) -> usize {
        read_recover(&self.files)
            .iter()
            .filter(|e| e.is_some())
            .count()
    }

    /// Registers a database/graph file with the buffer manager, opening or creating it.
    /// Returns the `graph_id` allocated for this file.
    pub fn register_graph<P: AsRef<Path>>(&self, path: P) -> Result<u32> {
        self.register_graph_with_options(path, false, false)
    }

    /// Registers a database/graph file with explicit read-only and OS file-locking options.
    ///
    /// When `lock_file` is `true`, acquires a non-blocking shared OS lock (`try_lock_shared`)
    /// in read-only mode or an exclusive OS lock (`try_lock`) in read-write mode, returning
    /// `DatabaseError::DatabaseLocked` if another handle holds a conflicting lock.
    pub fn register_graph_with_options<P: AsRef<Path>>(
        &self,
        path: P,
        read_only: bool,
        lock_file: bool,
    ) -> Result<u32> {
        let path_buf = path.as_ref().to_path_buf();
        let mode = if read_only {
            OpenMode::Read
        } else {
            OpenMode::ReadWriteCreate
        };
        let file = self.vfs.open(&path_buf, mode)?;

        if lock_file {
            match file.try_lock(read_only) {
                Ok(()) => {}
                Err(FileLockError::WouldBlock) => {
                    return Err(DatabaseError::DatabaseLocked(path_buf));
                }
                Err(FileLockError::Io(io_err)) => {
                    return Err(DatabaseError::Io(io_err));
                }
            }
        }

        // Check for an unrecovered rollback journal from a prior crash.
        let j_path = journal_path_for(&path_buf);
        if self.vfs.exists(&j_path) {
            if read_only {
                return Err(DatabaseError::CorruptedDatabase(
                    path_buf,
                    "Unrecovered rollback journal found; open the database in read-write mode to recover".into(),
                ));
            }
            recover_journal_file(&self.vfs, &j_path, &file)?;
        }

        // A commit record left by a commit whose journal deletion was not known durable (S10).
        // Removed once the directory sync succeeds; until then it stays and the graph is
        // unsettled (or, read-only, it is simply not a page).
        let mut unsettled = false;
        if read_commit_record(&file)?.is_some() && !read_only {
            unsettled = settle_commit_record(&self.vfs, &j_path, &file).is_err();
        }
        let mut file_size = file.len()?;
        if read_commit_record(&file)?.is_some() {
            file_size -= file_size % (PAGE_SIZE as u64);
        }
        if file_size % (PAGE_SIZE as u64) != 0 {
            return Err(DatabaseError::CorruptedDatabase(
                path_buf,
                format!(
                    "File size ({} bytes) is not a multiple of page size ({})",
                    file_size, PAGE_SIZE
                ),
            ));
        }

        let page_count = (file_size / (PAGE_SIZE as u64)) as u32;

        // Lock order: always acquire `state` before `files` to match `get_page` and avoid ABBA deadlocks.
        let mut state = lock_recover(&self.state);
        let mut files = write_recover(&self.files);

        let entry = FileEntry {
            file,
            path: path_buf,
            read_only,
        };
        let graph_id = if let Some(reused) = state.free_graph_ids.pop() {
            let idx = reused as usize;
            files[idx] = Some(entry);
            state.frames_by_graph[idx].clear();
            state.db_page_counts[idx] = Some(page_count);
            state.poisoned[idx] = None;
            lock_recover(&self.dirty_frames)[idx].clear();
            reused
        } else {
            let gid = files.len() as u32;
            files.push(Some(entry));
            state.frames_by_graph.push(HashSet::new());
            state.db_page_counts.push(Some(page_count));
            state.poisoned.push(None);
            lock_recover(&self.dirty_frames).push(HashSet::new());
            gid
        };
        if unsettled {
            lock_recover(&self.unsettled).insert(graph_id);
        }

        Ok(graph_id)
    }

    /// Unregisters `graph_id` from the buffer manager, releasing its cached frames, open file
    /// handle (and OS file lock), and recycling its `graph_id` slot.
    ///
    /// Any uncommitted write transaction is rolled back first; dirty frames of a writable,
    /// non-poisoned graph are flushed to disk before closing. Fails if any frame of `graph_id`
    /// is still pinned (e.g. a live `PageGuard` or `GraphCatalog`).
    pub fn unregister_graph(&self, graph_id: u32) -> Result<()> {
        if self.has_active_write_tx(graph_id) {
            let _ = self.rollback_write_tx(graph_id);
        }

        let (read_only, poisoned) = {
            let state = lock_recover(&self.state);
            if state
                .db_page_counts
                .get(graph_id as usize)
                .copied()
                .flatten()
                .is_none()
            {
                return Err(DatabaseError::InvalidGraphId(graph_id));
            }
            let poisoned = state
                .poisoned
                .get(graph_id as usize)
                .and_then(Option::as_ref)
                .is_some();
            let files = read_recover(&self.files);
            let read_only = files
                .get(graph_id as usize)
                .and_then(Option::as_ref)
                .map(|e| e.read_only)
                .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
            (read_only, poisoned)
        };

        if !read_only && !poisoned {
            self.flush_graph(graph_id)?;
        }

        // Lock order: `state` before `files`.
        let mut state = lock_recover(&self.state);
        if state
            .db_page_counts
            .get(graph_id as usize)
            .copied()
            .flatten()
            .is_none()
        {
            return Err(DatabaseError::InvalidGraphId(graph_id));
        }

        // Refuse to unregister while any page frame of this graph is still pinned.
        let graph_frame_indices: Vec<usize> = state
            .frames_by_graph
            .get(graph_id as usize)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default();
        for &frame_idx in &graph_frame_indices {
            let frame = self.frame(frame_idx);
            if frame.pins.load(Ordering::Acquire) != 0 {
                let page_number = read_recover(&frame.page_id).page_number;
                return Err(DatabaseError::Io(io::Error::other(format!(
                    "Cannot unregister graph {graph_id}: page {page_number} is still pinned",
                ))));
            }
        }

        for frame_idx in graph_frame_indices {
            let frame = self.frame(frame_idx);
            let pid = *read_recover(&frame.page_id);
            if pid.graph_id == graph_id && !pid.is_unassigned() {
                state.page_map.remove(&pid);
            }
            *write_recover(&frame.page_id) = PageId::unassigned();
            frame.dirty.store(false, Ordering::SeqCst);
            frame.second_chance.store(false, Ordering::SeqCst);
            frame.data.clear_poison();
        }
        if let Some(set) = state.frames_by_graph.get_mut(graph_id as usize) {
            set.clear();
        }
        if let Some(set) = lock_recover(&self.dirty_frames).get_mut(graph_id as usize) {
            set.clear();
        }

        let removed_file = {
            let mut files = write_recover(&self.files);
            files.get_mut(graph_id as usize).and_then(Option::take)
        };
        state.db_page_counts[graph_id as usize] = None;
        state.poisoned[graph_id as usize] = None;
        state.free_graph_ids.push(graph_id);
        drop(state);

        write_recover(&self.free_list_graphs).remove(&graph_id);
        lock_recover(&self.unsettled).remove(&graph_id);
        // Drop the DbFile outside all locks so OS lock release happens cleanly.
        drop(removed_file);
        Ok(())
    }

    /// Enables catalog `OFFSET_GC_PAGE` free-list page reuse for `graph_id`.
    /// Called by `GraphCatalog::create` and `GraphCatalog::open`.
    pub fn enable_catalog_free_list(&self, graph_id: u32) {
        write_recover(&self.free_list_graphs).insert(graph_id);
    }

    /// Allocates a zeroed 4 KB page for `graph_id`.
    /// When the catalog free-list is enabled for `graph_id`, pops from Page 0's `OFFSET_GC_PAGE`
    /// free-list stack before falling back to [`BufferManager::append_page`].
    pub fn allocate_page(self: &Arc<Self>, graph_id: u32) -> Result<PageGuard> {
        let use_gc = read_recover(&self.free_list_graphs).contains(&graph_id);
        if !use_gc {
            return self.append_page(graph_id);
        }

        let catalog_root = self.get_page(PageId::new(graph_id, 0))?;
        self.pop_free_page(graph_id, &catalog_root)
    }

    /// Pops a page from the catalog free list rooted in `catalog_root` (Page 0's
    /// `OFFSET_GC_PAGE`) and zeroes it, or appends a page if the list is empty.
    ///
    /// Every free-list operation ([`Self::allocate_page`], `PageAllocator`) goes through this
    /// method, [`Self::push_free_page`] or [`Self::free_page_count`], under one lock (S9): two
    /// paths under separate locks could pop the same page twice.
    pub fn pop_free_page(
        self: &Arc<Self>,
        graph_id: u32,
        catalog_root: &PageGuard,
    ) -> Result<PageGuard> {
        let _gc_guard = lock_recover(&self.gc_lock);
        let free_head = {
            let data = catalog_root.read();
            read_u32(&*data, OFFSET_GC_PAGE)
        };
        if free_head == 0 {
            return self.append_page(graph_id);
        }
        let page = self.get_page(PageId::new(graph_id, free_head))?;
        let next_free = {
            let data = page.read();
            read_u32(&*data, 0)
        };
        {
            let mut root_data = catalog_root.write();
            write_u32(&mut *root_data, OFFSET_GC_PAGE, next_free);
        }
        {
            let mut data = page.write();
            data.fill(0);
        }
        Ok(page)
    }

    /// Pushes `page_number` onto the catalog free list rooted in `catalog_root`, zeroing it
    /// except for the link. The caller ensures it is not Page 0.
    pub fn push_free_page(
        self: &Arc<Self>,
        graph_id: u32,
        page_number: u32,
        catalog_root: &PageGuard,
    ) -> Result<()> {
        let _gc_guard = lock_recover(&self.gc_lock);
        let current_head = {
            let root_data = catalog_root.read();
            read_u32(&*root_data, OFFSET_GC_PAGE)
        };
        let page = self.get_page(PageId::new(graph_id, page_number))?;
        {
            let mut data = page.write();
            data.fill(0);
            write_u32(&mut *data, 0, current_head);
        }
        {
            let mut root_data = catalog_root.write();
            write_u32(&mut *root_data, OFFSET_GC_PAGE, page_number);
        }
        Ok(())
    }

    /// Counts the pages on the catalog free list rooted in `catalog_root`; fails on a cycle.
    pub fn free_page_count(
        self: &Arc<Self>,
        graph_id: u32,
        catalog_root: &PageGuard,
    ) -> Result<u32> {
        let _gc_guard = lock_recover(&self.gc_lock);
        let mut head = {
            let data = catalog_root.read();
            read_u32(&*data, OFFSET_GC_PAGE)
        };
        let mut seen = std::collections::HashSet::new();
        while head != 0 {
            if !seen.insert(head) {
                return Err(DatabaseError::InvalidNodeFormat(
                    PageId::new(graph_id, head),
                    "Cycle detected in catalog free-page list".into(),
                ));
            }
            let page = self.get_page(PageId::new(graph_id, head))?;
            let data = page.read();
            head = read_u32(&*data, 0);
        }
        Ok(seen.len() as u32)
    }

    /// Records the unmodified 4 KB before-image of `page_id` in the active rollback journal
    /// (if a write transaction is active for `page_id.graph_id`).
    pub(crate) fn before_page_write(&self, page_id: PageId, original_bytes: &[u8; PAGE_SIZE]) {
        let mut journals = lock_recover(&self.journals);
        if let Some(journal) = journals.get_mut(&page_id.graph_id) {
            let _ = journal.record_page(page_id.page_number, original_bytes);
        }
    }

    /// Removes the commit record of `graph_id` if it has one (see [`CommitOutcome::Unsettled`]):
    /// syncs the journal's directory, then truncates the record. Fails, keeping the record,
    /// if the sync fails. Runs before anything else is written to the graph's file.
    fn settle(&self, graph_id: u32) -> Result<()> {
        let mut unsettled = lock_recover(&self.unsettled);
        if !unsettled.contains(&graph_id) {
            return Ok(());
        }
        let files = read_recover(&self.files);
        let entry = files
            .get(graph_id as usize)
            .and_then(Option::as_ref)
            .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
        settle_commit_record(&self.vfs, &journal_path_for(&entry.path), &entry.file)?;
        unsettled.remove(&graph_id);
        Ok(())
    }

    /// Begins an atomic page-level write transaction for `graph_id` backed by a rollback journal.
    pub fn begin_write_tx(&self, graph_id: u32) -> Result<()> {
        // A poisoned graph's hot journal must survive until a reopen: creating a new journal
        // would truncate it.
        self.check_usable(graph_id)?;
        // Ensure no transaction is already active for this graph
        {
            let journals = lock_recover(&self.journals);
            if journals.contains_key(&graph_id) {
                return Err(DatabaseError::Io(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("Write transaction already active for graph {}", graph_id),
                )));
            }
        }

        // A pending commit record must go before the new transaction can append pages over it.
        self.settle(graph_id)?;

        // Flush any pre-existing dirty frames for this graph so the on-disk file is clean
        self.flush_graph(graph_id)?;

        let db_path = {
            let files = read_recover(&self.files);
            let entry = files
                .get(graph_id as usize)
                .and_then(Option::as_ref)
                .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
            if entry.read_only {
                return Err(DatabaseError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Cannot begin a write transaction on a read-only database",
                )));
            }
            entry.path.clone()
        };
        let original_page_count = self.page_count(graph_id)?;

        let journal = ActiveJournal::create(&self.vfs, &db_path, original_page_count)?;
        lock_recover(&self.journals).insert(graph_id, journal);
        Ok(())
    }

    /// Commits the active write transaction for `graph_id`:
    /// 1. Syncs the rollback journal.
    /// 2. Flushes all dirty pages for `graph_id` to `.db` and calls `sync_all()`.
    /// 3. Deletes the rollback journal (atomic commit point).
    ///
    /// Tensor vectors written directly to the file ([`Self::write_direct`]) are made durable by
    /// the same sync as the pages.
    pub fn commit_write_tx(&self, graph_id: u32) -> Result<()> {
        // 1. Check for latched journal errors and sync pending before-images before writing .db
        {
            let mut journals = lock_recover(&self.journals);
            let journal = journals.get_mut(&graph_id).ok_or_else(|| {
                DatabaseError::Io(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("No active write transaction for graph {}", graph_id),
                ))
            })?;
            journal.sync()?;
        }

        // A panic left a page half-modified: committing would persist it. Fail before writing
        // anything; the journal stays, so the caller's rollback restores every page.
        if let Some(page) = self.find_torn_page(graph_id) {
            return Err(DatabaseError::TornPage(page));
        }

        // 2. Flush all dirty frames for this graph and sync the main DB file
        self.flush_graph(graph_id)?;

        // 3. Atomic commit point: invalidate the journal. The journal stays active until this
        //    succeeds, so on error the caller's rollback can still restore every page (S10).
        let outcome = match lock_recover(&self.journals).get_mut(&graph_id) {
            Some(j) => j.commit()?,
            None => CommitOutcome::Settled,
        };
        if let CommitOutcome::Unsettled { nonce } = outcome {
            // The commit stands either way; the record keeps a journal that comes back after
            // a crash from undoing it. If even this fails, nothing is left to roll back with:
            // the commit is reported, and only a power loss before the directory is synced
            // again could lose it. (Outside the `journals` lock: eviction takes the state
            // lock before it.)
            let page_count = self.page_count(graph_id)?;
            if let Some(entry) = read_recover(&self.files)
                .get(graph_id as usize)
                .and_then(Option::as_ref)
            {
                let _ = write_commit_record(&entry.file, page_count, nonce);
            }
            lock_recover(&self.unsettled).insert(graph_id);
        }

        // 4. Delete the invalidated journal (cleanup only; failures are harmless).
        if let Some(j) = lock_recover(&self.journals).remove(&graph_id) {
            j.remove_committed();
        }
        Ok(())
    }

    /// Rolls back the active write transaction for `graph_id`, restoring all original 4 KB pages
    /// from the rollback journal, truncating appended pages, and resyncing cached buffer frames.
    ///
    /// If the rollback fails, the graph is poisoned (see [`Self::check_usable`]): its cached
    /// pages may hold rolled-back bytes, and the journal still on disk is the only correct
    /// record of how to undo them, so nothing may run on this handle until a reopen recovers.
    pub fn rollback_write_tx(&self, graph_id: u32) -> Result<u32> {
        let res = self.rollback_write_tx_inner(graph_id);
        if let Err(e) = &res {
            self.poison(graph_id, e);
        }
        res
    }

    /// Fails with [`DatabaseError::NeedsRecovery`] if a rollback of `graph_id` failed.
    pub fn check_usable(&self, graph_id: u32) -> Result<()> {
        let state = lock_recover(&self.state);
        check_poison(&state, graph_id)
    }

    /// Marks `graph_id` unusable after a failed rollback. Its unpinned frames are dropped and
    /// pinned ones marked clean, so no rolled-back byte is ever served again or written back:
    /// the hot journal left on disk restores the file when the database is reopened.
    fn poison(&self, graph_id: u32, cause: &DatabaseError) {
        let mut state = lock_recover(&self.state);
        if let Some(p) = state.poisoned.get_mut(graph_id as usize) {
            p.get_or_insert_with(|| cause.to_string());
        }
        let indices: Vec<usize> = state
            .frames_by_graph
            .get(graph_id as usize)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default();
        for i in indices {
            let frame = self.frame(i);
            let pid = *read_recover(&frame.page_id);
            if pid.graph_id != graph_id || pid == PageId::unassigned() {
                continue;
            }
            frame.dirty.store(false, Ordering::SeqCst);
            if frame.pins.load(Ordering::SeqCst) == 0 && state.page_map.get(&pid) == Some(&i) {
                state.page_map.remove(&pid);
                if let Some(set) = state.frames_by_graph.get_mut(graph_id as usize) {
                    set.remove(&i);
                }
                *write_recover(&frame.page_id) = PageId::unassigned();
            }
        }
        if let Some(set) = lock_recover(&self.dirty_frames).get_mut(graph_id as usize) {
            set.clear();
        }
    }

    fn rollback_write_tx_inner(&self, graph_id: u32) -> Result<u32> {
        let Some(journal) = lock_recover(&self.journals).remove(&graph_id) else {
            return self.page_count(graph_id);
        };

        let logged_pages = journal.logged_pages().clone();
        let restored_page_count = {
            let files = read_recover(&self.files);
            let entry = files
                .get(graph_id as usize)
                .and_then(Option::as_ref)
                .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
            journal.rollback_into(&entry.file)?
        };

        // Synchronize in-memory frames and page count with the restored `.db` file. Under the
        // state lock, only bookkeeping: frames to re-read are pinned (so they are not evicted)
        // and marked clean (so no flush writes their rolled-back bytes). The re-reads wait for
        // frame locks, so they run after the state lock is released (S6).
        let mut reread = Vec::new();
        {
            let mut state = lock_recover(&self.state);
            if let Some(cnt) = state.db_page_counts.get_mut(graph_id as usize) {
                *cnt = Some(restored_page_count);
            }
            let indices: Vec<usize> = state
                .frames_by_graph
                .get(graph_id as usize)
                .map(|set| set.iter().copied().collect())
                .unwrap_or_default();
            for i in indices {
                let frame = self.frame(i);
                let pid = *read_recover(&frame.page_id);
                if pid.graph_id != graph_id {
                    continue;
                }
                if pid.page_number >= restored_page_count {
                    // Page was appended during the rolled-back tx: evict from map
                    state.page_map.remove(&pid);
                    if let Some(set) = state.frames_by_graph.get_mut(graph_id as usize) {
                        set.remove(&i);
                    }
                    *write_recover(&frame.page_id) = PageId::unassigned();
                    frame.dirty.store(false, Ordering::SeqCst);
                    frame.data.clear_poison();
                } else if frame.dirty.load(Ordering::SeqCst)
                    || logged_pages.contains(&pid.page_number)
                {
                    // A torn frame (writer panicked) is always dirty, since `PageGuard::write`
                    // marks it dirty and journals its before-image first; re-reading repairs it.
                    frame.pins.fetch_add(1, Ordering::Acquire);
                    frame.dirty.store(false, Ordering::SeqCst);
                    reread.push((i, pid));
                }
            }
            if let Some(set) = lock_recover(&self.dirty_frames).get_mut(graph_id as usize) {
                set.clear();
            }
        }

        // Re-read restored bytes in place (safe even for pinned frames like Page 0).
        let _unpin = UnpinOnDrop(self, reread.iter().map(|&(i, _)| i).collect());
        let mut failed = Vec::new();
        let mut first_err = None;
        {
            let files = read_recover(&self.files);
            let entry = files
                .get(graph_id as usize)
                .and_then(Option::as_ref)
                .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
            for &(i, pid) in &reread {
                let frame = self.frame(i);
                let offset = (pid.page_number as u64) * (PAGE_SIZE as u64);
                let mut data_guard = frame.data.write().unwrap_or_else(PoisonError::into_inner);
                match entry.file.read_exact_at(&mut *data_guard, offset) {
                    Ok(()) => frame.data.clear_poison(),
                    Err(e) => {
                        failed.push((i, pid));
                        first_err.get_or_insert(e);
                    }
                }
            }
        }
        if let Some(e) = first_err {
            // These frames still hold rolled-back bytes: drop them from the cache so the next
            // access re-reads the page instead of serving them.
            let mut state = lock_recover(&self.state);
            for (i, pid) in failed {
                if state.page_map.get(&pid) == Some(&i) {
                    state.page_map.remove(&pid);
                    if let Some(set) = state.frames_by_graph.get_mut(graph_id as usize) {
                        set.remove(&i);
                    }
                    *write_recover(&self.frame(i).page_id) = PageId::unassigned();
                }
            }
            return Err(e.into());
        }

        Ok(restored_page_count)
    }

    /// Returns `true` if a write transaction is currently active for `graph_id`.
    pub fn has_active_write_tx(&self, graph_id: u32) -> bool {
        lock_recover(&self.journals).contains_key(&graph_id)
    }

    /// Returns the total number of pages in the registered graph file.
    pub fn page_count(&self, graph_id: u32) -> Result<u32> {
        let state = lock_recover(&self.state);
        state
            .db_page_counts
            .get(graph_id as usize)
            .copied()
            .flatten()
            .ok_or(DatabaseError::InvalidGraphId(graph_id))
    }

    /// Retrieves an existing page from the buffer manager, reading it from disk if not cached.
    /// The returned `PageGuard` pins the frame until dropped.
    pub fn get_page(self: &Arc<Self>, page_id: PageId) -> Result<PageGuard> {
        let mut state = lock_recover(&self.state);
        check_poison(&state, page_id.graph_id)?;

        let max_pages = state
            .db_page_counts
            .get(page_id.graph_id as usize)
            .copied()
            .flatten()
            .ok_or(DatabaseError::InvalidGraphId(page_id.graph_id))?;

        if page_id.page_number >= max_pages {
            return Err(DatabaseError::PageOutOfBounds(page_id, max_pages));
        }

        if let Some(&frame_idx) = state.page_map.get(&page_id) {
            self.page_hits.fetch_add(1, Ordering::Relaxed);
            let frame = self.frame(frame_idx);
            if frame.data.is_poisoned() {
                self.repair_torn_frame_locked(frame_idx, page_id)?;
            }
            frame.pins.fetch_add(1, Ordering::Relaxed);
            if !frame.second_chance.load(Ordering::Relaxed) {
                frame.second_chance.store(true, Ordering::Relaxed);
            }
            return Ok(PageGuard::new(self.clone(), Arc::clone(frame), page_id));
        }

        // Frame not in cache: reserve an unmapped victim frame, then release `state` before
        // performing the disk read so other graphs hitting cached pages are not stalled by I/O.
        let victim_idx = self.find_available_frame_locked(&mut state)?;
        let frame = Arc::clone(self.frame(victim_idx));
        *write_recover(&frame.page_id) = PageId::unassigned();
        frame.pins.store(1, Ordering::SeqCst);
        frame.second_chance.store(false, Ordering::SeqCst);
        frame.dirty.store(false, Ordering::SeqCst);
        drop(state);

        // Perform the 4 KB disk read outside the `state` lock.
        let read_res = {
            let files = read_recover(&self.files);
            match files
                .get(page_id.graph_id as usize)
                .and_then(Option::as_ref)
            {
                Some(file_entry) => {
                    let offset = (page_id.page_number as u64) * (PAGE_SIZE as u64);
                    let mut data_guard = frame.data.write().unwrap_or_else(PoisonError::into_inner);
                    match file_entry.file.read_exact_at(&mut *data_guard, offset) {
                        Ok(()) => {
                            frame.data.clear_poison();
                            Ok(())
                        }
                        Err(e) => Err(DatabaseError::Io(e)),
                    }
                }
                None => Err(DatabaseError::InvalidGraphId(page_id.graph_id)),
            }
        };
        if let Err(err) = read_res {
            frame.pins.store(0, Ordering::Release);
            return Err(err);
        }

        // Re-acquire `state` to publish the loaded frame (or join a concurrent miss winner).
        let mut state = lock_recover(&self.state);
        if let Err(err) = check_poison(&state, page_id.graph_id) {
            frame.pins.store(0, Ordering::Release);
            return Err(err);
        }
        let Some(cur_max) = state
            .db_page_counts
            .get(page_id.graph_id as usize)
            .copied()
            .flatten()
        else {
            frame.pins.store(0, Ordering::Release);
            return Err(DatabaseError::InvalidGraphId(page_id.graph_id));
        };
        if page_id.page_number >= cur_max {
            frame.pins.store(0, Ordering::Release);
            return Err(DatabaseError::PageOutOfBounds(page_id, cur_max));
        }
        if let Some(&existing_idx) = state.page_map.get(&page_id) {
            // Another thread concurrently loaded the exact same page: release our spare frame.
            frame.pins.store(0, Ordering::Release);
            let existing = self.frame(existing_idx);
            if existing.data.is_poisoned() {
                self.repair_torn_frame_locked(existing_idx, page_id)?;
            }
            existing.pins.fetch_add(1, Ordering::Relaxed);
            if !existing.second_chance.load(Ordering::Relaxed) {
                existing.second_chance.store(true, Ordering::Relaxed);
            }
            return Ok(PageGuard::new(self.clone(), Arc::clone(existing), page_id));
        }

        self.page_misses.fetch_add(1, Ordering::Relaxed);
        *write_recover(&frame.page_id) = page_id;
        state.page_map.insert(page_id, victim_idx);
        state.frames_by_graph[page_id.graph_id as usize].insert(victim_idx);
        frame.second_chance.store(true, Ordering::SeqCst);

        Ok(PageGuard::new(self.clone(), frame, page_id))
    }

    /// Appends a new, zeroed, dirty page at the end of the specified graph file.
    /// The returned `PageGuard` pins the frame until dropped.
    pub fn append_page(self: &Arc<Self>, graph_id: u32) -> Result<PageGuard> {
        let mut state = lock_recover(&self.state);
        check_poison(&state, graph_id)?;

        let page_number = state
            .db_page_counts
            .get(graph_id as usize)
            .copied()
            .flatten()
            .ok_or(DatabaseError::InvalidGraphId(graph_id))?;

        let page_id = PageId::new(graph_id, page_number);

        // Claim the page number only once a frame is found: if every frame is pinned
        // (`BufferPoolFull`) or the eviction's write-back fails, the count must not move, or
        // the next append would skip a page and leave a hole nothing owns (S7). The state lock
        // is held throughout, so no other append can take the same number meanwhile.
        let victim_idx = self.find_available_frame_locked(&mut state)?;
        state.db_page_counts[graph_id as usize] = Some(page_number + 1);
        let frame = self.frame(victim_idx);

        {
            let mut data_guard = frame.data.write().unwrap_or_else(PoisonError::into_inner);
            data_guard.fill(0);
            frame.data.clear_poison();
        }

        *write_recover(&frame.page_id) = page_id;
        state.page_map.insert(page_id, victim_idx);
        state.frames_by_graph[graph_id as usize].insert(victim_idx);
        frame.pins.store(1, Ordering::SeqCst);
        frame.second_chance.store(true, Ordering::SeqCst);
        frame.dirty.store(true, Ordering::SeqCst);
        self.mark_frame_dirty(graph_id, victim_idx);

        Ok(PageGuard::new(self.clone(), Arc::clone(frame), page_id))
    }

    /// Reserves `n` pages at the end of `graph_id`'s file without giving them frames, for tensor
    /// extents, and returns the first one. The file grows to cover them (as zeros), so every
    /// page below the page count can be read. With `at_end = Some(p)`, reserves only if the file
    /// ends at page `p` (to extend a free run that ends there) and returns `None` otherwise.
    ///
    /// Inside a write transaction, rollback truncates the pages away like appended ones.
    pub fn reserve_pages(&self, graph_id: u32, n: u32, at_end: Option<u32>) -> Result<Option<u32>> {
        self.settle(graph_id)?;
        // The file grows now, not at a flush: the journal (its original page count) must be
        // durable first, or a crash could leave the new pages behind, owned by nothing.
        self.sync_journal(graph_id)?;
        let mut state = lock_recover(&self.state);
        check_poison(&state, graph_id)?;
        let count = state
            .db_page_counts
            .get(graph_id as usize)
            .copied()
            .flatten()
            .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
        if at_end.is_some_and(|p| p != count) {
            return Ok(None);
        }
        let new_count = count
            .checked_add(n)
            .ok_or_else(|| DatabaseError::Io(io::Error::other("database page count overflow")))?;
        {
            let files = read_recover(&self.files);
            let entry = files
                .get(graph_id as usize)
                .and_then(Option::as_ref)
                .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
            if entry.read_only {
                return Err(DatabaseError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Cannot extend a read-only database",
                )));
            }
            let len = new_count as u64 * PAGE_SIZE as u64;
            if entry.file.len()? < len {
                entry.file.set_len(len)?;
            }
        }
        state.db_page_counts[graph_id as usize] = Some(new_count);
        Ok(Some(count))
    }

    /// Drops the cached frames of `pages` of `graph_id`, dirty or not, so that bytes written
    /// directly to the file there (tensor vectors) are not overwritten by a stale frame nor
    /// hidden by one. Fails if one of them is pinned.
    pub fn discard_pages(&self, graph_id: u32, pages: std::ops::Range<u32>) -> Result<()> {
        let mut state = lock_recover(&self.state);
        if state.page_map.is_empty() {
            return Ok(());
        }
        for page_number in pages {
            let pid = PageId::new(graph_id, page_number);
            let Some(&i) = state.page_map.get(&pid) else {
                continue;
            };
            let frame = self.frame(i);
            if frame.pins.load(Ordering::Acquire) != 0 {
                return Err(DatabaseError::InvalidNodeFormat(
                    pid,
                    "a page given to a tensor extent is in use".into(),
                ));
            }
            state.page_map.remove(&pid);
            if let Some(set) = state.frames_by_graph.get_mut(graph_id as usize) {
                set.remove(&i);
            }
            *write_recover(&frame.page_id) = PageId::unassigned();
            frame.dirty.store(false, Ordering::SeqCst);
            self.clear_frame_dirty_if_clean(graph_id, i);
            frame.data.clear_poison();
        }
        Ok(())
    }

    /// Calls `f` with `graph_id`'s file, for direct reads that bypass the pool (tensor vectors).
    pub fn with_file<R>(&self, graph_id: u32, f: impl FnOnce(&DbFile) -> R) -> Result<R> {
        let files = read_recover(&self.files);
        let entry = files
            .get(graph_id as usize)
            .and_then(Option::as_ref)
            .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
        Ok(f(&entry.file))
    }

    /// Writes `bytes` at `offset` of `graph_id`'s file, bypassing the pool and the journal.
    /// Only for tensor vectors of slots no committed state refers to.
    pub fn write_direct(&self, graph_id: u32, bytes: &[u8], offset: u64) -> Result<()> {
        self.settle(graph_id)?;
        self.check_usable(graph_id)?;
        let files = read_recover(&self.files);
        let entry = files
            .get(graph_id as usize)
            .and_then(Option::as_ref)
            .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
        if entry.read_only {
            return Err(DatabaseError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Cannot write to a read-only database",
            )));
        }
        Ok(entry.file.write_all_at(bytes, offset)?)
    }

    /// Unpins a page frame by index (used internally by `UnpinOnDrop`).
    #[inline]
    pub(crate) fn unpin(&self, frame_idx: usize) {
        let frame = self.frame(frame_idx);
        let old_pins = frame.pins.fetch_sub(1, Ordering::Release);
        debug_assert!(old_pins > 0, "Attempted to unpin page with 0 pins");
    }

    #[inline]
    pub(crate) fn get_frame_read(&self, frame_idx: usize) -> RwLockReadGuard<'_, [u8; PAGE_SIZE]> {
        // A poisoned frame is "torn" (a writer panicked mid-modification). Guards on it can only
        // exist from before the panic; `get_page` refuses to hand out new ones.
        self.frame(frame_idx)
            .data
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Clock eviction algorithm. Finds an unpinned frame, flushing it if dirty.
    fn find_available_frame_locked(&self, state: &mut BufferManagerState) -> Result<usize> {
        let mut iterations = 0;
        let max_iterations = self.page_pool_size * 2 + 1;

        while iterations < max_iterations {
            let candidate_idx = state.clock;
            state.clock = (state.clock + 1) % self.page_pool_size;
            iterations += 1;

            let Some(frame) = self.frames[candidate_idx].get() else {
                // Slot has never been used yet: allocate its 4 KB frame on first use.
                let _ = self.frame_or_init(candidate_idx);
                return Ok(candidate_idx);
            };

            if frame.pins.load(Ordering::Acquire) != 0 {
                continue;
            }

            if frame.second_chance.swap(false, Ordering::Relaxed) {
                continue;
            }

            let old_page_id = *read_recover(&frame.page_id);
            if frame.data.is_poisoned() {
                // Torn frame: its bytes must never reach `.db`. Inside a write transaction,
                // keep it for rollback to restore; outside one, drop the torn change.
                if !old_page_id.is_unassigned()
                    && lock_recover(&self.journals).contains_key(&old_page_id.graph_id)
                {
                    continue;
                }
                frame.dirty.store(false, Ordering::SeqCst);
                frame.data.clear_poison();
            }

            // Candidate found! If dirty, flush to disk.
            if frame.dirty.load(Ordering::SeqCst) && !old_page_id.is_unassigned() {
                let synced = self.sync_journal(old_page_id.graph_id)?;
                self.write_back_frame(candidate_idx, old_page_id)?;
                self.dirty_flushes.fetch_add(1, Ordering::Relaxed);
                if synced {
                    // The journal sync (an fsync) is the expensive part of a dirty eviction.
                    // Amortize it: write back the next dirty frames too, so the following
                    // evictions find clean frames and need no sync of their own.
                    self.write_back_ahead_locked(state.clock, old_page_id.graph_id)?;
                }
            }

            if !old_page_id.is_unassigned() {
                state.page_map.remove(&old_page_id);
                if let Some(set) = state.frames_by_graph.get_mut(old_page_id.graph_id as usize) {
                    set.remove(&candidate_idx);
                }
                self.clear_frame_dirty_if_clean(old_page_id.graph_id, candidate_idx);
                self.evictions.fetch_add(1, Ordering::Relaxed);
            }

            return Ok(candidate_idx);
        }

        Err(DatabaseError::BufferPoolFull)
    }

    /// Handles a request for a torn frame: one whose data lock is poisoned because a writer
    /// panicked while modifying it, so its bytes may be half-updated.
    ///
    /// - Inside a write transaction for the page's graph, the page's before-image is in the
    ///   journal, so rollback restores it; until then the page is refused with `TornPage`.
    /// - Outside a transaction, if nobody holds the frame, the torn in-memory change is dropped
    ///   and the page re-read from disk (losing only the change that panicked).
    fn repair_torn_frame_locked(&self, frame_idx: usize, page_id: PageId) -> Result<()> {
        let frame = self.frame(frame_idx);
        if frame.pins.load(Ordering::Acquire) != 0
            || lock_recover(&self.journals).contains_key(&page_id.graph_id)
        {
            return Err(DatabaseError::TornPage(page_id.page_number));
        }
        let files = read_recover(&self.files);
        let entry = files
            .get(page_id.graph_id as usize)
            .and_then(Option::as_ref)
            .ok_or(DatabaseError::InvalidGraphId(page_id.graph_id))?;
        let offset = (page_id.page_number as u64) * (PAGE_SIZE as u64);
        let mut data_guard = frame.data.write().unwrap_or_else(PoisonError::into_inner);
        entry.file.read_exact_at(&mut *data_guard, offset)?;
        frame.dirty.store(false, Ordering::SeqCst);
        frame.data.clear_poison();
        drop(data_guard);
        self.clear_frame_dirty_if_clean(page_id.graph_id, frame_idx);
        Ok(())
    }

    /// Writes back up to `EVICTION_FLUSH_BATCH` dirty, unpinned frames of `graph_id`, scanning
    /// in clock order from `start` (the next eviction candidates). Must be called with the state
    /// lock held and the graph's journal just synced.
    ///
    /// Safe without page locks: a frame unpinned under the state lock has no `PageGuard`, and a
    /// new one can only be obtained through `get_page`, which needs that lock; so nothing can
    /// write the frame concurrently. Its before-image was journaled before it was first
    /// modified, and the journal was just synced, so the undo-before-write rule holds. The
    /// frames stay cached; only their dirty flag is cleared.
    fn write_back_ahead_locked(&self, start: usize, graph_id: u32) -> Result<()> {
        let batch = EVICTION_FLUSH_BATCH.min(self.page_pool_size / 4).max(1);
        let mut written = 0;
        for step in 0..self.page_pool_size {
            let idx = (start + step) % self.page_pool_size;
            let Some(frame) = self.frames[idx].get() else {
                continue;
            };
            if frame.pins.load(Ordering::Acquire) != 0
                || !frame.dirty.load(Ordering::SeqCst)
                || frame.data.is_poisoned()
            {
                continue;
            }
            let page_id = *read_recover(&frame.page_id);
            if page_id.is_unassigned() || page_id.graph_id != graph_id {
                continue;
            }
            self.write_back_frame(idx, page_id)?;
            self.dirty_flushes.fetch_add(1, Ordering::Relaxed);
            written += 1;
            if written == batch {
                break;
            }
        }
        Ok(())
    }

    /// Syncs the rollback journal of `graph_id`, if a write transaction is active.
    /// Returns `true` if records were pending, i.e. an actual fsync was needed.
    fn sync_journal(&self, graph_id: u32) -> Result<bool> {
        let mut journals = lock_recover(&self.journals);
        match journals.get_mut(&graph_id) {
            Some(journal) => {
                let pending = journal.has_unsynced();
                journal.sync()?;
                Ok(pending)
            }
            None => Ok(false),
        }
    }

    /// Writes a dirty frame's bytes to its page in the `.db` file and clears its dirty bit.
    /// The caller must have synced the graph's journal (undo-before-write) and must keep the
    /// frame from being evicted (state lock held with the frame unpinned, or a pin).
    ///
    /// The bit is cleared while the frame's read lock is held, before the write: a writer needs
    /// the write lock to change the frame and sets the bit under it, so a change made after
    /// these bytes were read marks the frame dirty again instead of being lost (S6). On a
    /// write error the bit is restored. Refuses torn frames (see
    /// [`Self::repair_torn_frame_locked`]).
    fn write_back_frame(&self, frame_idx: usize, page_id: PageId) -> Result<()> {
        let frame = self.frame(frame_idx);
        let data_guard = self.get_frame_read(frame_idx);
        if frame.data.is_poisoned() {
            return Err(DatabaseError::TornPage(page_id.page_number));
        }
        let files = read_recover(&self.files);
        let Some(entry) = files
            .get(page_id.graph_id as usize)
            .and_then(Option::as_ref)
        else {
            frame.dirty.store(false, Ordering::SeqCst);
            return Ok(());
        };
        if entry.read_only {
            return Err(DatabaseError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Attempted to flush dirty page on a read-only database",
            )));
        }
        frame.dirty.store(false, Ordering::SeqCst);
        let offset = (page_id.page_number as u64) * (PAGE_SIZE as u64);
        if let Err(e) = entry.file.write_all_at(&*data_guard, offset) {
            frame.dirty.store(true, Ordering::SeqCst);
            self.mark_frame_dirty(page_id.graph_id, frame_idx);
            return Err(e.into());
        }
        drop(data_guard);
        self.clear_frame_dirty_if_clean(page_id.graph_id, frame_idx);
        #[cfg(test)]
        tests::after_write_back(self, page_id);
        Ok(())
    }

    /// Flushes all dirty pages belonging to `graph_id` to disk and syncs that file.
    ///
    /// Torn frames (see `Self::repair_torn_frame_locked`) are skipped, never written; the other
    /// pages are still flushed and synced, then `TornPage` is returned.
    pub fn flush_graph(&self, graph_id: u32) -> Result<()> {
        self.flush_frames(Some(graph_id))
    }

    /// Returns the page number of a torn frame of `graph_id` in the pool, if any.
    fn find_torn_page(&self, graph_id: u32) -> Option<u32> {
        let state = lock_recover(&self.state);
        let set = state.frames_by_graph.get(graph_id as usize)?;
        for &i in set {
            let frame = self.frame(i);
            if !frame.data.is_poisoned() {
                continue;
            }
            let page_id = *read_recover(&frame.page_id);
            if !page_id.is_unassigned() && page_id.graph_id == graph_id {
                return Some(page_id.page_number);
            }
        }
        None
    }

    /// Flushes all dirty pages currently in the buffer pool to disk and syncs files.
    /// Torn frames are skipped (never written) and reported as `TornPage` after the rest.
    pub fn flush_all(&self) -> Result<()> {
        self.flush_frames(None)
    }

    /// Flushes the dirty frames of `graph_id` (or of every graph), then syncs the file(s).
    ///
    /// Uses the per-graph `dirty_frames` set so single-graph commits are O(dirty_pages) rather
    /// than O(pool_size). Dirty frames are pinned under the state lock, so none is evicted or
    /// reassigned, and written back after it is released (S6).
    fn flush_frames(&self, graph_id: Option<u32>) -> Result<()> {
        let mut torn = None;
        let mut targets = Vec::new();
        {
            let _state = lock_recover(&self.state);
            let candidates: Vec<usize> = {
                let dirty = lock_recover(&self.dirty_frames);
                match graph_id {
                    Some(gid) => dirty
                        .get(gid as usize)
                        .map(|set| set.iter().copied().collect())
                        .unwrap_or_default(),
                    None => dirty.iter().flat_map(|set| set.iter().copied()).collect(),
                }
            };
            for i in candidates {
                let Some(frame) = self.frames[i].get() else {
                    continue;
                };
                if !frame.dirty.load(Ordering::SeqCst) {
                    continue;
                }
                let page_id = *read_recover(&frame.page_id);
                if page_id.is_unassigned() || graph_id.is_some_and(|g| g != page_id.graph_id) {
                    continue;
                }
                if frame.data.is_poisoned() {
                    torn.get_or_insert(page_id.page_number);
                    continue;
                }
                frame.pins.fetch_add(1, Ordering::Acquire);
                targets.push((i, page_id));
            }
        }
        let _unpin = UnpinOnDrop(self, targets.iter().map(|&(i, _)| i).collect());

        let mut graphs: Vec<u32> = targets.iter().map(|&(_, p)| p.graph_id).collect();
        graphs.dedup();
        for g in graphs {
            self.settle(g)?;
        }

        for &(i, page_id) in &targets {
            // Strict undo-before-write rule: if a rollback journal is active for this graph,
            // all logged before-images are synced before any dirty page is written.
            self.sync_journal(page_id.graph_id)?;
            match self.write_back_frame(i, page_id) {
                Ok(()) => {}
                // Torn while we waited for its lock (a writer panicked).
                Err(DatabaseError::TornPage(p)) => {
                    torn.get_or_insert(p);
                }
                Err(e) => return Err(e),
            }
        }

        let files = read_recover(&self.files);
        for (gid, entry) in files.iter().enumerate() {
            let Some(entry) = entry.as_ref() else {
                continue;
            };
            if !entry.read_only && graph_id.is_none_or(|g| g as usize == gid) {
                entry.file.sync_all()?;
            }
        }

        match torn {
            Some(page) => Err(DatabaseError::TornPage(page)),
            None => Ok(()),
        }
    }
}

/// Unpins the listed frames when dropped (also on early error returns).
struct UnpinOnDrop<'a>(&'a BufferManager, Vec<usize>);

impl Drop for UnpinOnDrop<'_> {
    fn drop(&mut self) {
        for &i in &self.1 {
            self.0.unpin(i);
        }
    }
}

impl Drop for BufferManager {
    fn drop(&mut self) {
        // Roll back any uncommitted write transactions before flushing remaining clean graphs
        let active_ids: Vec<u32> = lock_recover(&self.journals).keys().copied().collect();
        for gid in active_ids {
            let _ = self.rollback_write_tx(gid);
        }
        let _ = self.flush_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    type Hook = Box<dyn Fn(PageId) + Send>;

    /// A hook run right after a frame's bytes are written back, for the buffer manager at the
    /// given address only (other tests' managers are unaffected).
    static AFTER_WRITE_BACK: Mutex<Option<(usize, Hook)>> = Mutex::new(None);

    pub(super) fn after_write_back(bm: &BufferManager, page_id: PageId) {
        let hook = lock_recover(&AFTER_WRITE_BACK);
        if let Some((addr, f)) = hook.as_ref()
            && *addr == bm as *const BufferManager as usize
        {
            f(page_id);
        }
    }

    /// Pages reserved for tensor extents grow the file, take direct writes, and go away on
    /// rollback; `at_end` only reserves at the given end of file; discarded frames are dropped.
    #[test]
    fn reserve_pages_direct_writes_and_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("g.db");
        let bm = BufferManager::with_page_count(8).unwrap();
        let g = bm.register_graph(&path).unwrap();
        bm.append_page(g).unwrap().write()[0] = 7;
        bm.flush_graph(g).unwrap();

        bm.begin_write_tx(g).unwrap();
        assert_eq!(bm.reserve_pages(g, 3, None).unwrap(), Some(1));
        assert_eq!(bm.page_count(g).unwrap(), 4);
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            4 * PAGE_SIZE as u64
        );
        // Reserved pages read as zeros through the pool too.
        assert!(
            bm.get_page(PageId::new(g, 3))
                .unwrap()
                .read()
                .iter()
                .all(|&b| b == 0)
        );
        assert_eq!(bm.reserve_pages(g, 1, Some(3)).unwrap(), None);
        assert_eq!(bm.reserve_pages(g, 1, Some(4)).unwrap(), Some(4));

        bm.write_direct(g, &[9u8; 10], 2 * PAGE_SIZE as u64 + 5)
            .unwrap();
        let mut buf = [0u8; 10];
        bm.with_file(g, |f| f.read_exact_at(&mut buf, 2 * PAGE_SIZE as u64 + 5))
            .unwrap()
            .unwrap();
        assert_eq!(buf, [9u8; 10]);

        // A cached (even dirty) frame over a page that takes direct writes is dropped.
        bm.get_page(PageId::new(g, 2)).unwrap().write()[0] = 1;
        bm.discard_pages(g, 1..5).unwrap();
        assert_eq!(bm.get_page(PageId::new(g, 2)).unwrap().read()[0], 0);
        let pinned = bm.get_page(PageId::new(g, 3)).unwrap();
        assert!(bm.discard_pages(g, 3..4).is_err());
        drop(pinned);

        assert_eq!(bm.rollback_write_tx(g).unwrap(), 1);
        assert_eq!(bm.page_count(g).unwrap(), 1);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), PAGE_SIZE as u64);
        assert_eq!(bm.get_page(PageId::new(g, 0)).unwrap().read()[0], 7);
    }

    /// S6: a page written while it is being flushed must stay dirty, so the next flush writes
    /// the change. The hook lets a writer change the page right after its bytes reach the file.
    #[test]
    fn write_during_flush_keeps_dirty_bit() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let bm = BufferManager::with_page_count(4).unwrap();
        let g = bm.register_graph(tmp.path()).unwrap();
        let page = bm.append_page(g).unwrap();
        page.write()[0] = 1;

        let (go_tx, go_rx) = mpsc::channel::<()>();
        let writer_page = page.clone();
        let writer = std::thread::spawn(move || {
            go_rx.recv().unwrap();
            writer_page.write()[0] = 2;
        });
        let go_tx = Mutex::new(Some(go_tx));
        *lock_recover(&AFTER_WRITE_BACK) = Some((
            Arc::as_ptr(&bm) as usize,
            Box::new(move |_| {
                if let Some(tx) = lock_recover(&go_tx).take() {
                    tx.send(()).unwrap();
                    // Give the writer time to change the page (it may block on the frame lock).
                    std::thread::sleep(Duration::from_millis(100));
                }
            }),
        ));

        bm.flush_all().unwrap();
        writer.join().unwrap();
        *lock_recover(&AFTER_WRITE_BACK) = None;
        bm.flush_all().unwrap();

        let on_disk = std::fs::read(tmp.path()).unwrap();
        assert_eq!(
            on_disk[0], 2,
            "the change made during the first flush was lost"
        );
    }

    /// Concurrent cold misses on the exact same pages exercise the lock-free `read_exact_at` path
    /// and duplicate-miss coalescing without corrupting page contents or leaking pins.
    #[test]
    fn concurrent_same_page_cold_misses_coalesce_safely() {
        use std::sync::Barrier;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("concurrent.db");
        {
            let writer_bm = BufferManager::with_page_count(16).unwrap();
            let g = writer_bm.register_graph(&path).unwrap();
            for p in 0..8u8 {
                let page = writer_bm.append_page(g).unwrap();
                page.write().fill(p.wrapping_add(11));
            }
            writer_bm.flush_graph(g).unwrap();
        }

        let bm = BufferManager::with_page_count(32).unwrap();
        let g = bm.register_graph_with_options(&path, true, false).unwrap();
        let threads = 8;
        let barrier = Arc::new(Barrier::new(threads));
        let mut handles = Vec::new();
        for _ in 0..threads {
            let bm = Arc::clone(&bm);
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for p in 0..8u32 {
                    let guard = bm.get_page(PageId::new(g, p)).unwrap();
                    let expected = (p as u8).wrapping_add(11);
                    assert!(guard.read().iter().all(|&b| b == expected));
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        // All guards dropped; unregistering must succeed cleanly (zero leaked pins).
        bm.unregister_graph(g).unwrap();
        assert_eq!(bm.active_graph_count(), 0);
    }
}
