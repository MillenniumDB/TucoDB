use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use crate::catalog::header::{OFFSET_GC_PAGE, read_u32, write_u32};
use crate::error::{DatabaseError, Result};
use crate::storage::file::{FileLockError, PositionedIo, try_lock_file};
use crate::storage::journal::{ActiveJournal, journal_path_for, recover_journal_file};
use crate::storage::lock::{lock_recover, read_recover, write_recover};
use crate::storage::page::{PAGE_SIZE, PageGuard, PageId};

pub const DEFAULT_PAGE_POOL_SIZE_BYTES: usize = 1024 * 1024 * 1024; // 1 GB
/// Default buffer pool size (64 MB) tailored for embedded Rust, Python, and JS/TS usage.
pub const DEFAULT_EMBEDDED_BUFFER_POOL_BYTES: usize = 64 * 1024 * 1024; // 64 MB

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
    pub(crate) data: RwLock<[u8; PAGE_SIZE]>,
    pub(crate) pins: AtomicU32,
    pub(crate) second_chance: AtomicBool,
    pub(crate) dirty: AtomicBool,
    pub(crate) page_id: RwLock<PageId>,
}

impl Frame {
    fn new() -> Self {
        Self {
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
    db_page_counts: Vec<u32>,
}

struct FileEntry {
    file: File,
    path: PathBuf,
    read_only: bool,
}

pub struct BufferManager {
    page_pool_size: usize,
    frames: Box<[Frame]>,
    state: Mutex<BufferManagerState>,
    files: RwLock<Vec<FileEntry>>,
    journals: Mutex<HashMap<u32, ActiveJournal>>,
    free_list_graphs: RwLock<HashSet<u32>>,
    gc_lock: Mutex<()>,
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
        let num_pages = pool_size_bytes / PAGE_SIZE;
        Self::with_page_count(num_pages.max(1))
    }

    /// Creates a new BufferManager with a specific number of page frames.
    pub fn with_page_count(num_pages: usize) -> Result<Arc<Self>> {
        let mut frames = Vec::with_capacity(num_pages);
        for _ in 0..num_pages {
            frames.push(Frame::new());
        }

        Ok(Arc::new(Self {
            page_pool_size: num_pages,
            frames: frames.into_boxed_slice(),
            state: Mutex::new(BufferManagerState {
                clock: 0,
                page_map: HashMap::with_capacity_and_hasher(num_pages, PageIdBuildHasher),
                db_page_counts: Vec::new(),
            }),
            files: RwLock::new(Vec::new()),
            journals: Mutex::new(HashMap::new()),
            free_list_graphs: RwLock::new(HashSet::new()),
            gc_lock: Mutex::new(()),
            page_hits: AtomicU64::new(0),
            page_misses: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
            dirty_flushes: AtomicU64::new(0),
        }))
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
    pub fn page_pool_size(&self) -> usize {
        self.page_pool_size
    }

    /// Returns the main database file path registered for `graph_id`.
    pub fn graph_path(&self, graph_id: u32) -> Result<PathBuf> {
        let files = read_recover(&self.files);
        let entry = files
            .get(graph_id as usize)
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
            .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
        Ok(entry.read_only)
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
        let file = if read_only {
            OpenOptions::new().read(true).open(&path_buf)?
        } else {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path_buf)?
        };

        if lock_file {
            match try_lock_file(&file, read_only) {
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
        if j_path.exists() {
            if read_only {
                return Err(DatabaseError::CorruptedDatabase(
                    path_buf,
                    "Unrecovered rollback journal found; open the database in read-write mode to recover".into(),
                ));
            }
            recover_journal_file(&j_path, &file)?;
        }

        let file_size = file.metadata()?.len();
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

        let mut files = write_recover(&self.files);
        let mut state = lock_recover(&self.state);

        let graph_id = files.len() as u32;
        files.push(FileEntry {
            file,
            path: path_buf,
            read_only,
        });
        state.db_page_counts.push(page_count);

        Ok(graph_id)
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

        let _gc_guard = lock_recover(&self.gc_lock);
        let catalog_root = self.get_page(PageId::new(graph_id, 0))?;
        let free_head = {
            let data = catalog_root.read();
            read_u32(&*data, OFFSET_GC_PAGE)
        };

        if free_head != 0 {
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
        } else {
            drop(catalog_root);
            self.append_page(graph_id)
        }
    }

    /// Records the unmodified 4 KB before-image of `page_id` in the active rollback journal
    /// (if a write transaction is active for `page_id.graph_id`).
    pub(crate) fn before_page_write(&self, page_id: PageId, original_bytes: &[u8; PAGE_SIZE]) {
        let mut journals = lock_recover(&self.journals);
        if let Some(journal) = journals.get_mut(&page_id.graph_id) {
            let _ = journal.record_page(page_id.page_number, original_bytes);
        }
    }

    /// Begins an atomic page-level write transaction for `graph_id` backed by a rollback journal.
    pub fn begin_write_tx(&self, graph_id: u32) -> Result<()> {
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

        // Flush any pre-existing dirty frames for this graph so the on-disk file is clean
        self.flush_graph(graph_id)?;

        let (db_path, original_page_count) = {
            let files = read_recover(&self.files);
            let entry = files
                .get(graph_id as usize)
                .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
            if entry.read_only {
                return Err(DatabaseError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Cannot begin a write transaction on a read-only database",
                )));
            }
            let page_count = self.page_count(graph_id)?;
            (entry.path.clone(), page_count)
        };

        let journal = ActiveJournal::create(&db_path, original_page_count)?;
        lock_recover(&self.journals).insert(graph_id, journal);
        Ok(())
    }

    /// Commits the active write transaction for `graph_id`:
    /// 1. Syncs the rollback journal.
    /// 2. Flushes all dirty pages for `graph_id` to `.db` and calls `sync_all()`.
    /// 3. Deletes the rollback journal (atomic commit point).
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

        // 3. Remove the journal file (atomic commit point)
        let journal = lock_recover(&self.journals).remove(&graph_id);
        if let Some(j) = journal {
            j.commit_and_remove()?;
        }
        Ok(())
    }

    /// Rolls back the active write transaction for `graph_id`, restoring all original 4 KB pages
    /// from the rollback journal, truncating appended pages, and resyncing cached buffer frames.
    pub fn rollback_write_tx(&self, graph_id: u32) -> Result<u32> {
        let Some(journal) = lock_recover(&self.journals).remove(&graph_id) else {
            return self.page_count(graph_id);
        };

        let logged_pages = journal.logged_pages().clone();
        let restored_page_count = {
            let files = read_recover(&self.files);
            let entry = files
                .get(graph_id as usize)
                .ok_or(DatabaseError::InvalidGraphId(graph_id))?;
            journal.rollback_into(&entry.file)?
        };

        // Synchronize in-memory frames and page count with the restored `.db` file
        let mut state = lock_recover(&self.state);
        if let Some(cnt) = state.db_page_counts.get_mut(graph_id as usize) {
            *cnt = restored_page_count;
        }

        let files = read_recover(&self.files);
        let entry = &files[graph_id as usize];

        for frame in self.frames.iter() {
            let pid = *read_recover(&frame.page_id);
            if pid.graph_id != graph_id {
                continue;
            }
            if pid.page_number >= restored_page_count {
                // Page was appended during the rolled-back tx: evict from map
                state.page_map.remove(&pid);
                *write_recover(&frame.page_id) = PageId::unassigned();
                frame.dirty.store(false, Ordering::SeqCst);
                frame.data.clear_poison();
            } else if frame.dirty.load(Ordering::SeqCst) || logged_pages.contains(&pid.page_number) {
                // Re-read restored bytes in place (safe even for pinned frames like Page 0)
                // A torn frame (writer panicked) is always dirty, since `PageGuard::write` marks
                // it dirty and journals its before-image first; re-reading repairs it.
                let offset = (pid.page_number as u64) * (PAGE_SIZE as u64);
                let mut data_guard = frame.data.write().unwrap_or_else(PoisonError::into_inner);
                entry.file.read_exact_at(&mut *data_guard, offset)?;
                frame.dirty.store(false, Ordering::SeqCst);
                frame.data.clear_poison();
            }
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
            .ok_or(DatabaseError::InvalidGraphId(graph_id))
    }

    /// Retrieves an existing page from the buffer manager, reading it from disk if not cached.
    /// The returned `PageGuard` pins the frame until dropped.
    pub fn get_page(self: &Arc<Self>, page_id: PageId) -> Result<PageGuard> {
        let mut state = lock_recover(&self.state);

        let max_pages = state
            .db_page_counts
            .get(page_id.graph_id as usize)
            .copied()
            .ok_or(DatabaseError::InvalidGraphId(page_id.graph_id))?;

        if page_id.page_number >= max_pages {
            return Err(DatabaseError::PageOutOfBounds(page_id, max_pages));
        }

        if let Some(&frame_idx) = state.page_map.get(&page_id) {
            self.page_hits.fetch_add(1, Ordering::Relaxed);
            let frame = &self.frames[frame_idx];
            if frame.data.is_poisoned() {
                self.repair_torn_frame_locked(frame_idx, page_id)?;
            }
            frame.pins.fetch_add(1, Ordering::Relaxed);
            if !frame.second_chance.load(Ordering::Relaxed) {
                frame.second_chance.store(true, Ordering::Relaxed);
            }
            return Ok(PageGuard::new(self.clone(), frame_idx, page_id));
        }

        // Frame not in cache, find victim frame
        let victim_idx = self.find_available_frame_locked(&mut state)?;
        let frame = &self.frames[victim_idx];

        // Read page data from disk
        let files = read_recover(&self.files);
        let file_entry = &files[page_id.graph_id as usize];
        let offset = (page_id.page_number as u64) * (PAGE_SIZE as u64);

        {
            let mut data_guard = frame.data.write().unwrap_or_else(PoisonError::into_inner);
            file_entry.file.read_exact_at(&mut *data_guard, offset)?;
            frame.data.clear_poison();
        }
        self.page_misses.fetch_add(1, Ordering::Relaxed);

        *write_recover(&frame.page_id) = page_id;
        state.page_map.insert(page_id, victim_idx);
        frame.pins.store(1, Ordering::SeqCst);
        frame.second_chance.store(true, Ordering::SeqCst);
        frame.dirty.store(false, Ordering::SeqCst);

        Ok(PageGuard::new(self.clone(), victim_idx, page_id))
    }

    /// Appends a new, zeroed, dirty page at the end of the specified graph file.
    /// The returned `PageGuard` pins the frame until dropped.
    pub fn append_page(self: &Arc<Self>, graph_id: u32) -> Result<PageGuard> {
        let mut state = lock_recover(&self.state);

        let page_number = *state
            .db_page_counts
            .get(graph_id as usize)
            .ok_or(DatabaseError::InvalidGraphId(graph_id))?;

        let page_id = PageId::new(graph_id, page_number);
        state.db_page_counts[graph_id as usize] += 1;

        let victim_idx = self.find_available_frame_locked(&mut state)?;
        let frame = &self.frames[victim_idx];

        {
            let mut data_guard = frame.data.write().unwrap_or_else(PoisonError::into_inner);
            data_guard.fill(0);
            frame.data.clear_poison();
        }

        *write_recover(&frame.page_id) = page_id;
        state.page_map.insert(page_id, victim_idx);
        frame.pins.store(1, Ordering::SeqCst);
        frame.second_chance.store(true, Ordering::SeqCst);
        frame.dirty.store(true, Ordering::SeqCst);

        Ok(PageGuard::new(self.clone(), victim_idx, page_id))
    }

    /// Increments the pin count on an already-pinned frame (used by `PageGuard::clone`).
    #[inline]
    pub(crate) fn pin_frame(&self, frame_idx: usize) {
        self.frames[frame_idx].pins.fetch_add(1, Ordering::Relaxed);
    }

    /// Unpins a page frame. Called automatically by `PageGuard::drop`.
    #[inline]
    pub(crate) fn unpin(&self, frame_idx: usize) {
        let frame = &self.frames[frame_idx];
        let old_pins = frame.pins.fetch_sub(1, Ordering::Release);
        debug_assert!(old_pins > 0, "Attempted to unpin page with 0 pins");
    }

    pub(crate) fn mark_dirty(&self, frame_idx: usize) {
        self.frames[frame_idx].dirty.store(true, Ordering::Release);
    }

    #[inline]
    pub(crate) fn get_frame_read(&self, frame_idx: usize) -> RwLockReadGuard<'_, [u8; PAGE_SIZE]> {
        // A poisoned frame is "torn" (a writer panicked mid-modification). Guards on it can only
        // exist from before the panic; `get_page` refuses to hand out new ones.
        self.frames[frame_idx]
            .data
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[inline]
    pub(crate) fn get_frame_write(
        &self,
        frame_idx: usize,
    ) -> RwLockWriteGuard<'_, [u8; PAGE_SIZE]> {
        self.frames[frame_idx]
            .data
            .write()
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

            let frame = &self.frames[candidate_idx];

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
                self.write_frame_data(candidate_idx, old_page_id)?;
                frame.dirty.store(false, Ordering::SeqCst);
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
        let frame = &self.frames[frame_idx];
        if frame.pins.load(Ordering::Acquire) != 0
            || lock_recover(&self.journals).contains_key(&page_id.graph_id)
        {
            return Err(DatabaseError::TornPage(page_id.page_number));
        }
        let files = read_recover(&self.files);
        let entry = files
            .get(page_id.graph_id as usize)
            .ok_or(DatabaseError::InvalidGraphId(page_id.graph_id))?;
        let offset = (page_id.page_number as u64) * (PAGE_SIZE as u64);
        let mut data_guard = frame.data.write().unwrap_or_else(PoisonError::into_inner);
        entry.file.read_exact_at(&mut *data_guard, offset)?;
        frame.dirty.store(false, Ordering::SeqCst);
        frame.data.clear_poison();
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
            let frame = &self.frames[idx];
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
            self.write_frame_data(idx, page_id)?;
            frame.dirty.store(false, Ordering::SeqCst);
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

    fn flush_frame_data(&self, frame_idx: usize, page_id: PageId) -> Result<()> {
        // Strict undo-before-write rule: if a rollback journal is active for this graph,
        // ensure all logged before-images are synced to disk before flushing any dirty page.
        self.sync_journal(page_id.graph_id)?;
        self.write_frame_data(frame_idx, page_id)
    }

    /// Writes a frame's bytes to its page in the `.db` file (no journal sync).
    /// Refuses torn frames (see [`Self::repair_torn_frame_locked`]).
    fn write_frame_data(&self, frame_idx: usize, page_id: PageId) -> Result<()> {
        if self.frames[frame_idx].data.is_poisoned() {
            return Err(DatabaseError::TornPage(page_id.page_number));
        }
        let files = read_recover(&self.files);
        if let Some(entry) = files.get(page_id.graph_id as usize) {
            if entry.read_only {
                return Err(DatabaseError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Attempted to flush dirty page on a read-only database",
                )));
            }
            let offset = (page_id.page_number as u64) * (PAGE_SIZE as u64);
            let data_guard = self.get_frame_read(frame_idx);
            entry.file.write_all_at(&*data_guard, offset)?;
        }
        Ok(())
    }

    /// Flushes all dirty pages belonging to `graph_id` to disk and syncs that file.
    ///
    /// Torn frames (see [`Self::repair_torn_frame_locked`]) are skipped, never written; the other
    /// pages are still flushed and synced, then `TornPage` is returned.
    pub fn flush_graph(&self, graph_id: u32) -> Result<()> {
        let _state = lock_recover(&self.state);
        let mut torn = None;
        for (i, frame) in self.frames.iter().enumerate() {
            if frame.dirty.load(Ordering::SeqCst) {
                let page_id = *read_recover(&frame.page_id);
                if page_id.graph_id == graph_id {
                    if frame.data.is_poisoned() {
                        torn.get_or_insert(page_id.page_number);
                        continue;
                    }
                    self.flush_frame_data(i, page_id)?;
                    frame.dirty.store(false, Ordering::SeqCst);
                }
            }
        }

        let files = read_recover(&self.files);
        if let Some(entry) = files.get(graph_id as usize)
            && !entry.read_only
        {
            entry.file.sync_all()?;
        }

        match torn {
            Some(page) => Err(DatabaseError::TornPage(page)),
            None => Ok(()),
        }
    }

    /// Returns the page number of a torn frame of `graph_id` in the pool, if any.
    fn find_torn_page(&self, graph_id: u32) -> Option<u32> {
        self.frames.iter().find_map(|frame| {
            if !frame.data.is_poisoned() {
                return None;
            }
            let page_id = *read_recover(&frame.page_id);
            (!page_id.is_unassigned() && page_id.graph_id == graph_id).then_some(page_id.page_number)
        })
    }

    /// Flushes all dirty pages currently in the buffer pool to disk and syncs files.
    /// Torn frames are skipped (never written) and reported as `TornPage` after the rest.
    pub fn flush_all(&self) -> Result<()> {
        let _state = lock_recover(&self.state);
        let mut torn = None;
        for (i, frame) in self.frames.iter().enumerate() {
            if frame.dirty.load(Ordering::SeqCst) {
                let page_id = *read_recover(&frame.page_id);
                if !page_id.is_unassigned() {
                    if frame.data.is_poisoned() {
                        torn.get_or_insert(page_id.page_number);
                        continue;
                    }
                    self.flush_frame_data(i, page_id)?;
                    frame.dirty.store(false, Ordering::SeqCst);
                }
            }
        }

        let files = read_recover(&self.files);
        for entry in files.iter() {
            if !entry.read_only {
                entry.file.sync_all()?;
            }
        }

        match torn {
            Some(page) => Err(DatabaseError::TornPage(page)),
            None => Ok(()),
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
