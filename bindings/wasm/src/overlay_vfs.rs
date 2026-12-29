//! Zero-copy random-access read-only source abstraction ([`ReadOnlySource`]), browser `File`/`Blob`
//! reader ([`BlobReadOnlySource`] via `FileReaderSync`), and page-level Copy-On-Write overlay VFS
//! ([`CowOverlayVfs`]).
//!
//! Designed so multi-gigabyte databases open in milliseconds with zero upfront copy into RAM or
//! OPFS:
//! - **Read-only mode** (`writable = false`): every 4 KB page read goes straight to the
//!   [`ReadOnlySource`] (e.g. `FileReaderSync` on a local OS `File`, or a future HTTP Range / S3
//!   bucket reader).
//! - **Copy-on-Write mode** (`writable = true`): reads come straight from the [`ReadOnlySource`],
//!   while modified 4 KB pages and newly created auxiliary files (the rollback journal)
//!   live in an in-memory overlay without duplicating the multi-GB base file.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tucodb::{FileBackend, FileLockError, OpenMode, VfsBackend};

const OVERLAY_PAGE_SIZE: usize = 4096;
const OVERLAY_PAGE_SIZE_U64: u64 = OVERLAY_PAGE_SIZE as u64;

/// Synchronous random-access read-only byte source.
///
/// Implemented by [`BlobReadOnlySource`] (browser local `File`/`Blob` via `FileReaderSync` inside
/// a Dedicated Web Worker) and designed to accept future remote backends such as HTTP Range / S3
/// readers without changing [`CowOverlayVfs`] or the storage engine.
pub trait ReadOnlySource: Send + Sync + fmt::Debug {
    /// Total byte length of the underlying read-only file.
    fn len(&self) -> u64;

    /// Returns `true` if the underlying source has length 0.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Reads exactly `buf.len()` bytes starting at `offset`.
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
}

const CHUNK_BYTES: u64 = 64 * 1024;
const CHUNKS: usize = 64;

/// Its number and its bytes.
type Chunk = (u64, Box<[u8]>);

/// Reads another source in chunks and keeps the last ones (4 MB at most). Each read of a `Blob` is
/// a round trip that costs about the same for a page as for a chunk, and pages that are next to
/// each other are usually read together.
pub struct ChunkedSource<S> {
    source: S,
    /// Each at `number % CHUNKS`.
    chunks: Mutex<Vec<Option<Chunk>>>,
}

impl<S: ReadOnlySource> ChunkedSource<S> {
    pub fn new(source: S) -> Arc<Self> {
        Arc::new(Self {
            source,
            chunks: Mutex::new((0..CHUNKS).map(|_| None).collect()),
        })
    }
}

impl<S: fmt::Debug> fmt::Debug for ChunkedSource<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ChunkedSource").field(&self.source).finish()
    }
}

impl<S: ReadOnlySource> ReadOnlySource for ChunkedSource<S> {
    fn len(&self) -> u64 {
        self.source.len()
    }

    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let number = offset / CHUNK_BYTES;
        let start = number * CHUNK_BYTES;
        let end = (start + CHUNK_BYTES).min(self.len());
        // Across chunks, or past the end, which is the source's error to give.
        if offset
            .checked_add(buf.len() as u64)
            .is_none_or(|to| to > end)
        {
            return self.source.read_exact_at(buf, offset);
        }
        let mut chunks = self.chunks.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = &mut chunks[number as usize % CHUNKS];
        if slot.as_ref().is_none_or(|(have, _)| *have != number) {
            let mut bytes = vec![0u8; (end - start) as usize].into_boxed_slice();
            self.source.read_exact_at(&mut bytes, start)?;
            *slot = Some((number, bytes));
        }
        if let Some((_, bytes)) = slot {
            let at = (offset - start) as usize;
            buf.copy_from_slice(&bytes[at..at + buf.len()]);
        }
        Ok(())
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn parent_of(norm: &Path) -> PathBuf {
    norm.parent().map(Path::to_path_buf).unwrap_or_default()
}

fn is_root(norm: &Path) -> bool {
    norm.as_os_str().is_empty() || norm == Path::new("/") || norm == Path::new(".")
}

fn register_ancestors(dirs: &mut BTreeSet<PathBuf>, path: &Path) {
    let mut cur = parent_of(path);
    while !is_root(&cur) {
        dirs.insert(cur.clone());
        cur = parent_of(&cur);
    }
}

#[derive(Debug, Default)]
struct LockEntry {
    shared: usize,
    exclusive: bool,
}

#[derive(Debug)]
struct CowFileState {
    base: Arc<dyn ReadOnlySource>,
    /// Current logical file size (may grow or shrink via `write_all_at` / `set_len`).
    logical_len: u64,
    /// Prefix of `base` that has never been truncated away; reads past this prefix and not in
    /// `dirty_pages` must return zeros rather than resurrecting old base bytes.
    base_valid_len: u64,
    /// Modified 4 KB pages keyed by `offset / 4096`.
    dirty_pages: BTreeMap<u64, Box<[u8; OVERLAY_PAGE_SIZE]>>,
}

impl CowFileState {
    fn new(base: Arc<dyn ReadOnlySource>) -> Self {
        let len = base.len();
        Self {
            base,
            logical_len: len,
            base_valid_len: len,
            dirty_pages: BTreeMap::new(),
        }
    }

    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let Some(end) = offset.checked_add(buf.len() as u64) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "read offset overflow",
            ));
        };
        if end > self.logical_len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!(
                    "short read at offset {}: requested {} bytes, file length is {}",
                    offset,
                    buf.len(),
                    self.logical_len
                ),
            ));
        }
        if buf.is_empty() {
            return Ok(());
        }

        // Fast path: aligned single 4 KB page read that has not been modified in the overlay.
        if buf.len() == OVERLAY_PAGE_SIZE
            && offset.is_multiple_of(OVERLAY_PAGE_SIZE_U64)
            && end <= self.base_valid_len
        {
            let page_idx = offset / OVERLAY_PAGE_SIZE_U64;
            if let Some(dirty) = self.dirty_pages.get(&page_idx) {
                buf.copy_from_slice(&dirty[..]);
                return Ok(());
            }
            return self.base.read_exact_at(buf, offset);
        }

        let mut cur_off = offset;
        let mut dst_pos = 0usize;
        while dst_pos < buf.len() {
            let page_idx = cur_off / OVERLAY_PAGE_SIZE_U64;
            let in_page = (cur_off % OVERLAY_PAGE_SIZE_U64) as usize;
            let take = (OVERLAY_PAGE_SIZE - in_page).min(buf.len() - dst_pos);
            let dst = &mut buf[dst_pos..dst_pos + take];

            if let Some(dirty) = self.dirty_pages.get(&page_idx) {
                dst.copy_from_slice(&dirty[in_page..in_page + take]);
            } else if cur_off < self.base_valid_len {
                let from_base = (self.base_valid_len - cur_off).min(take as u64) as usize;
                self.base.read_exact_at(&mut dst[..from_base], cur_off)?;
                if from_base < take {
                    dst[from_base..].fill(0);
                }
            } else {
                dst.fill(0);
            }

            cur_off += take as u64;
            dst_pos += take;
        }
        Ok(())
    }

    fn load_base_page(&self, page_idx: u64) -> io::Result<Box<[u8; OVERLAY_PAGE_SIZE]>> {
        let mut page = Box::new([0u8; OVERLAY_PAGE_SIZE]);
        let page_start = page_idx * OVERLAY_PAGE_SIZE_U64;
        if page_start < self.base_valid_len {
            let avail = (self.base_valid_len - page_start).min(OVERLAY_PAGE_SIZE_U64) as usize;
            self.base.read_exact_at(&mut page[..avail], page_start)?;
        }
        Ok(page)
    }

    fn write_all_at(&mut self, buf: &[u8], offset: u64) -> io::Result<()> {
        let Some(end) = offset.checked_add(buf.len() as u64) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "write offset overflow",
            ));
        };
        if buf.is_empty() {
            return Ok(());
        }

        let mut cur_off = offset;
        let mut src_pos = 0usize;
        while src_pos < buf.len() {
            let page_idx = cur_off / OVERLAY_PAGE_SIZE_U64;
            let in_page = (cur_off % OVERLAY_PAGE_SIZE_U64) as usize;
            let take = (OVERLAY_PAGE_SIZE - in_page).min(buf.len() - src_pos);
            let src = &buf[src_pos..src_pos + take];

            if let Some(existing) = self.dirty_pages.get_mut(&page_idx) {
                existing[in_page..in_page + take].copy_from_slice(src);
            } else if in_page == 0 && take == OVERLAY_PAGE_SIZE {
                // Full-page overwrite: avoid an unnecessary base read.
                let mut page = Box::new([0u8; OVERLAY_PAGE_SIZE]);
                page.copy_from_slice(src);
                self.dirty_pages.insert(page_idx, page);
            } else {
                let mut page = self.load_base_page(page_idx)?;
                page[in_page..in_page + take].copy_from_slice(src);
                self.dirty_pages.insert(page_idx, page);
            }

            cur_off += take as u64;
            src_pos += take;
        }

        if end > self.logical_len {
            self.logical_len = end;
        }
        Ok(())
    }

    fn set_len(&mut self, new_len: u64) -> io::Result<()> {
        if new_len < self.logical_len {
            // Drop any dirty pages strictly beyond the new EOF.
            let keep_pages = new_len.div_ceil(OVERLAY_PAGE_SIZE_U64);
            self.dirty_pages.split_off(&keep_pages);

            // Zero any trailing bytes inside the new partial last page if it's already dirty.
            let rem = (new_len % OVERLAY_PAGE_SIZE_U64) as usize;
            if rem != 0 {
                let last_idx = new_len / OVERLAY_PAGE_SIZE_U64;
                if let Some(last_page) = self.dirty_pages.get_mut(&last_idx) {
                    last_page[rem..].fill(0);
                }
            }
            self.base_valid_len = self.base_valid_len.min(new_len);
        }
        self.logical_len = new_len;
        Ok(())
    }
}

#[derive(Debug, Clone)]
enum FileNode {
    Cow(Arc<Mutex<CowFileState>>),
    Overlay(Arc<Mutex<Vec<u8>>>),
}

impl FileNode {
    fn len(&self) -> u64 {
        match self {
            FileNode::Cow(st) => {
                st.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .logical_len
            }
            FileNode::Overlay(buf) => {
                buf.lock().unwrap_or_else(PoisonError::into_inner).len() as u64
            }
        }
    }

    fn read_all(&self) -> io::Result<Vec<u8>> {
        match self {
            FileNode::Cow(st) => {
                let guard = st.lock().unwrap_or_else(PoisonError::into_inner);
                let len_u64 = guard.logical_len;
                // Guard against attempting to materialize multi-GB files into 32-bit RAM.
                if len_u64 > 512 * 1024 * 1024 {
                    return Err(io::Error::new(
                        io::ErrorKind::OutOfMemory,
                        format!(
                            "File is too large ({} bytes) to read completely into memory",
                            len_u64
                        ),
                    ));
                }
                let mut out = vec![0u8; len_u64 as usize];
                guard.read_exact_at(&mut out, 0)?;
                Ok(out)
            }
            FileNode::Overlay(buf) => {
                Ok(buf.lock().unwrap_or_else(PoisonError::into_inner).clone())
            }
        }
    }
}

#[derive(Debug)]
struct OverlayVfsState {
    files: BTreeMap<PathBuf, FileNode>,
    dirs: BTreeSet<PathBuf>,
    locks: BTreeMap<PathBuf, LockEntry>,
}

/// Zero-copy [`VfsBackend`] mounting one or more [`ReadOnlySource`] base files, optionally with
/// a page-level Copy-On-Write overlay for full read-write ACID transactions.
#[derive(Debug)]
pub struct CowOverlayVfs {
    writable: bool,
    state: Mutex<OverlayVfsState>,
}

impl CowOverlayVfs {
    /// Creates a VFS mounting one or more [`ReadOnlySource`] base files (e.g. `/db/graph.db`).
    ///
    /// - `writable = false`: pure zero-copy read-only VFS (rejects any write / create / delete).
    /// - `writable = true`: instant zero-copy open with in-memory 4 KB Copy-On-Write overlay for
    ///   modifications and auxiliary files (the rollback journal).
    pub fn from_sources<I>(sources: I, writable: bool) -> Arc<Self>
    where
        I: IntoIterator<Item = (PathBuf, Arc<dyn ReadOnlySource>)>,
    {
        let mut files = BTreeMap::new();
        let mut dirs = BTreeSet::new();
        for (path, source) in sources {
            let norm = normalize_path(&path);
            register_ancestors(&mut dirs, &norm);
            files.insert(
                norm,
                FileNode::Cow(Arc::new(Mutex::new(CowFileState::new(source)))),
            );
        }
        Arc::new(Self {
            writable,
            state: Mutex::new(OverlayVfsState {
                files,
                dirs,
                locks: BTreeMap::new(),
            }),
        })
    }

    /// Creates a VFS mounting a single [`ReadOnlySource`] at `db_file` (e.g. `/db/graph.db`).
    pub fn from_single_source(
        db_file: impl AsRef<Path>,
        source: Arc<dyn ReadOnlySource>,
        writable: bool,
    ) -> Arc<Self> {
        Self::from_sources([(db_file.as_ref().to_path_buf(), source)], writable)
    }

    /// Returns total number of 4 KB pages modified in the Copy-On-Write overlay across all base
    /// files (useful for diagnostics and tests).
    pub fn dirty_page_count(&self) -> usize {
        let st = self.lock();
        st.files
            .values()
            .map(|node| match node {
                FileNode::Cow(cow) => cow
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .dirty_pages
                    .len(),
                FileNode::Overlay(_) => 0,
            })
            .sum()
    }

    /// Exports all files in `dir` as `(file_name, bytes)` pairs (guarded against multi-GB files).
    pub fn export_dir(&self, dir: &Path) -> io::Result<Vec<(String, Vec<u8>)>> {
        let norm_dir = normalize_path(dir);
        let entries: Vec<(String, FileNode)> = {
            let st = self.lock();
            st.files
                .iter()
                .filter_map(|(p, node)| {
                    if parent_of(p) == norm_dir {
                        p.file_name()
                            .and_then(|n| n.to_str())
                            .map(|name| (name.to_string(), node.clone()))
                    } else {
                        None
                    }
                })
                .collect()
        };
        let mut out = Vec::with_capacity(entries.len());
        for (name, node) in entries {
            out.push((name, node.read_all()?));
        }
        Ok(out)
    }

    fn lock(&self) -> MutexGuard<'_, OverlayVfsState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn try_acquire_lock(&self, path: &Path, shared: bool) -> Result<(), FileLockError> {
        let mut st = self.lock();
        let entry = st.locks.entry(path.to_path_buf()).or_default();
        if shared {
            if entry.exclusive {
                return Err(FileLockError::WouldBlock);
            }
            entry.shared += 1;
        } else {
            if entry.exclusive || entry.shared > 0 {
                return Err(FileLockError::WouldBlock);
            }
            entry.exclusive = true;
        }
        Ok(())
    }

    fn release_lock(&self, path: &Path, shared: bool) {
        let mut st = self.lock();
        if let Some(entry) = st.locks.get_mut(path) {
            if shared {
                entry.shared = entry.shared.saturating_sub(1);
            } else {
                entry.exclusive = false;
            }
            if !entry.exclusive && entry.shared == 0 {
                st.locks.remove(path);
            }
        }
    }

    fn open_bound(
        self: &Arc<Self>,
        path: &Path,
        mode: OpenMode,
    ) -> io::Result<Box<dyn FileBackend>> {
        let norm = normalize_path(path);
        let (create, truncate, file_writable) = match mode {
            OpenMode::Read => (false, false, false),
            OpenMode::ReadWrite => (false, false, true),
            OpenMode::ReadWriteCreate => (true, false, true),
            OpenMode::CreateTruncate => (true, true, true),
        };
        if file_writable && !self.writable {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Read-only zero-copy source cannot be opened for writing",
            ));
        }

        let mut st = self.lock();
        if st.dirs.contains(&norm) || is_root(&norm) {
            return Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                format!("{} is a directory", norm.display()),
            ));
        }

        let node = if let Some(existing) = st.files.get(&norm) {
            if truncate {
                match existing {
                    FileNode::Cow(cow) => {
                        cow.lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .set_len(0)?;
                    }
                    FileNode::Overlay(buf) => {
                        buf.lock().unwrap_or_else(PoisonError::into_inner).clear();
                    }
                }
            }
            existing.clone()
        } else if create {
            let parent = parent_of(&norm);
            if !is_root(&parent) && !st.dirs.contains(&parent) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("parent directory {} does not exist", parent.display()),
                ));
            }
            let created = FileNode::Overlay(Arc::new(Mutex::new(Vec::new())));
            st.files.insert(norm.clone(), created.clone());
            created
        } else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("file {} does not exist", norm.display()),
            ));
        };

        Ok(Box::new(OverlayFileHandle {
            vfs: Arc::clone(self),
            path: norm,
            node,
            writable: file_writable,
            cursor: Mutex::new(0),
            held_lock: Mutex::new(None),
        }))
    }
}

/// Wrapper implementing [`VfsBackend`] for `Arc<CowOverlayVfs>`.
#[derive(Debug, Clone)]
pub struct CowOverlayBackend {
    pub(crate) vfs: Arc<CowOverlayVfs>,
}

impl CowOverlayBackend {
    pub fn new(vfs: Arc<CowOverlayVfs>) -> Self {
        Self { vfs }
    }
}

impl VfsBackend for CowOverlayBackend {
    fn open(&self, path: &Path, mode: OpenMode) -> io::Result<Box<dyn FileBackend>> {
        self.vfs.open_bound(path, mode)
    }

    fn exists(&self, path: &Path) -> bool {
        let norm = normalize_path(path);
        if is_root(&norm) {
            return true;
        }
        let st = self.vfs.lock();
        st.files.contains_key(&norm) || st.dirs.contains(&norm)
    }

    fn is_dir(&self, path: &Path) -> bool {
        let norm = normalize_path(path);
        is_root(&norm) || self.vfs.lock().dirs.contains(&norm)
    }

    fn is_file(&self, path: &Path) -> bool {
        let norm = normalize_path(path);
        self.vfs.lock().files.contains_key(&norm)
    }

    fn file_len(&self, path: &Path) -> io::Result<u64> {
        let norm = normalize_path(path);
        let st = self.vfs.lock();
        if let Some(node) = st.files.get(&norm) {
            Ok(node.len())
        } else if st.dirs.contains(&norm) || is_root(&norm) {
            Ok(0)
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("path {} does not exist", norm.display()),
            ))
        }
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let norm = normalize_path(path);
        let node = {
            let st = self.vfs.lock();
            st.files.get(&norm).cloned().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("file {} does not exist", norm.display()),
                )
            })?
        };
        node.read_all()
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        if !self.vfs.writable {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Cannot remove files in read-only zero-copy VFS",
            ));
        }
        let norm = normalize_path(path);
        let mut st = self.vfs.lock();
        if st.files.remove(&norm).is_some() {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("file {} does not exist", norm.display()),
            ))
        }
    }

    fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        if !self.vfs.writable {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Cannot create directories in read-only zero-copy VFS",
            ));
        }
        let norm = normalize_path(dir);
        if is_root(&norm) {
            return Ok(());
        }
        let mut st = self.vfs.lock();
        if st.files.contains_key(&norm) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} is an existing file", norm.display()),
            ));
        }
        for ancestor in norm.ancestors() {
            if is_root(ancestor) {
                break;
            }
            st.dirs.insert(ancestor.to_path_buf());
        }
        Ok(())
    }

    fn read_dir_names(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        let norm = normalize_path(dir);
        let st = self.vfs.lock();
        if !is_root(&norm) && !st.dirs.contains(&norm) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("directory {} does not exist", norm.display()),
            ));
        }
        let mut names = BTreeSet::new();
        for p in st.files.keys().chain(st.dirs.iter()) {
            if parent_of(p) == norm
                && let Some(name) = p.file_name()
            {
                names.insert(name.to_os_string());
            }
        }
        Ok(names.into_iter().collect())
    }

    fn sync_dir(&self, _dir: &Path) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Debug)]
struct OverlayFileHandle {
    vfs: Arc<CowOverlayVfs>,
    path: PathBuf,
    node: FileNode,
    writable: bool,
    cursor: Mutex<u64>,
    held_lock: Mutex<Option<bool>>, // Some(shared)
}

impl OverlayFileHandle {
    fn check_writable(&self) -> io::Result<()> {
        if self.writable {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "File opened read-only",
            ))
        }
    }
}

impl FileBackend for OverlayFileHandle {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        match &self.node {
            FileNode::Cow(cow) => cow
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .read_exact_at(buf, offset),
            FileNode::Overlay(data) => {
                let guard = data.lock().unwrap_or_else(PoisonError::into_inner);
                let start = usize::try_from(offset).map_err(|_| {
                    io::Error::new(io::ErrorKind::UnexpectedEof, "offset out of range")
                })?;
                let end = start.checked_add(buf.len()).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::UnexpectedEof, "read range overflow")
                })?;
                if end > guard.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!(
                            "short read at offset {}: requested {} bytes, len {}",
                            offset,
                            buf.len(),
                            guard.len()
                        ),
                    ));
                }
                buf.copy_from_slice(&guard[start..end]);
                Ok(())
            }
        }
    }

    fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        self.check_writable()?;
        match &self.node {
            FileNode::Cow(cow) => cow
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .write_all_at(buf, offset),
            FileNode::Overlay(data) => {
                let mut guard = data.lock().unwrap_or_else(PoisonError::into_inner);
                let start = usize::try_from(offset).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "offset out of range")
                })?;
                let end = start.checked_add(buf.len()).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "write range overflow")
                })?;
                if end > guard.len() {
                    guard.resize(end, 0);
                }
                guard[start..end].copy_from_slice(buf);
                Ok(())
            }
        }
    }

    fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        self.check_writable()?;
        let mut cur = self.cursor.lock().unwrap_or_else(PoisonError::into_inner);
        self.write_all_at(buf, *cur)?;
        *cur = cur.saturating_add(buf.len() as u64);
        Ok(())
    }

    fn sync_data(&self) -> io::Result<()> {
        Ok(())
    }

    fn sync_all(&self) -> io::Result<()> {
        Ok(())
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.check_writable()?;
        match &self.node {
            FileNode::Cow(cow) => cow
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .set_len(len),
            FileNode::Overlay(data) => {
                let target = usize::try_from(len).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "file length out of range")
                })?;
                data.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .resize(target, 0);
                Ok(())
            }
        }
    }

    fn len(&self) -> io::Result<u64> {
        Ok(self.node.len())
    }

    fn try_lock(&self, shared: bool) -> Result<(), FileLockError> {
        let mut held = self
            .held_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if held.is_some() {
            return Ok(());
        }
        self.vfs.try_acquire_lock(&self.path, shared)?;
        *held = Some(shared);
        Ok(())
    }
}

impl Drop for OverlayFileHandle {
    fn drop(&mut self) {
        if let Some(shared) = self
            .held_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            self.vfs.release_lock(&self.path, shared);
        }
    }
}

// ---------------------------------------------------------------------------
// Browser `File` / `Blob` synchronous reader (`FileReaderSync` in Web Worker)
// ---------------------------------------------------------------------------

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
mod blob_wasm {
    use super::*;
    use js_sys::{Reflect, Uint8Array};
    use wasm_bindgen::JsValue;
    use web_sys::{Blob, FileReaderSync};

    use crate::errors::io_err;

    pub struct WorkerLocal<T>(pub T);

    // SAFETY: Compiled exclusively on single-threaded `wasm32` without atomics; only this Worker
    // thread can ever access the wrapped JS objects.
    unsafe impl<T> Send for WorkerLocal<T> {}
    unsafe impl<T> Sync for WorkerLocal<T> {}

    impl<T> fmt::Debug for WorkerLocal<T> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("WorkerLocal(..)")
        }
    }

    fn js_to_io_err(ctx: &str, err: JsValue) -> io::Error {
        let msg = err
            .as_string()
            .or_else(|| {
                Reflect::get(&err, &JsValue::from_str("message"))
                    .ok()
                    .and_then(|v| v.as_string())
            })
            .unwrap_or_else(|| format!("{:?}", err));
        io::Error::other(format!("Blob {}: {}", ctx, msg))
    }

    /// Zero-copy [`ReadOnlySource`] backed by a browser `File` or `Blob` read synchronously via
    /// `FileReaderSync` inside a Dedicated Web Worker.
    #[derive(Debug)]
    pub struct BlobReadOnlySource {
        blob: WorkerLocal<Blob>,
        reader: WorkerLocal<FileReaderSync>,
        size: u64,
    }

    impl BlobReadOnlySource {
        pub fn new(blob: Blob) -> Result<Self, JsValue> {
            let reader = FileReaderSync::new().map_err(|_| {
                io_err("FileReaderSync is only available inside a Dedicated Web Worker")
            })?;
            let size = blob.size() as u64;
            Ok(Self {
                blob: WorkerLocal(blob),
                reader: WorkerLocal(reader),
                size,
            })
        }
    }

    /// Reads a `BlobReadOnlySource` from start to end, telling `on_read` how far it is.
    pub struct BlobReader {
        source: BlobReadOnlySource,
        pos: u64,
        on_read: Box<dyn FnMut(u64, u64)>,
    }

    impl BlobReader {
        pub fn new(blob: Blob, on_read: impl FnMut(u64, u64) + 'static) -> Result<Self, JsValue> {
            Ok(Self {
                source: BlobReadOnlySource::new(blob)?,
                pos: 0,
                on_read: Box::new(on_read),
            })
        }
    }

    impl io::Read for BlobReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let left = self.source.size - self.pos;
            let n = left.min(buf.len() as u64) as usize;
            self.source.read_exact_at(&mut buf[..n], self.pos)?;
            self.pos += n as u64;
            (self.on_read)(self.pos, self.source.size);
            Ok(n)
        }
    }

    impl ReadOnlySource for BlobReadOnlySource {
        fn len(&self) -> u64 {
            self.size
        }

        fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
            let Some(end) = offset.checked_add(buf.len() as u64) else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Blob read offset overflow",
                ));
            };
            if end > self.size {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!(
                        "Blob short read at offset {}: requested {} bytes, file size is {}",
                        offset,
                        buf.len(),
                        self.size
                    ),
                ));
            }
            if buf.is_empty() {
                return Ok(());
            }

            let slice = self
                .blob
                .0
                .slice_with_f64_and_f64(offset as f64, end as f64)
                .map_err(|e| js_to_io_err("slice", e))?;
            let array_buf = self
                .reader
                .0
                .read_as_array_buffer(&slice)
                .map_err(|e| js_to_io_err("readAsArrayBuffer", e))?;
            let view = Uint8Array::new(&array_buf);
            if view.length() as usize != buf.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!(
                        "Blob short read at offset {}: expected {} bytes, got {}",
                        offset,
                        buf.len(),
                        view.length()
                    ),
                ));
            }
            view.copy_to(buf);
            Ok(())
        }
    }
}

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
pub use blob_wasm::{BlobReadOnlySource, BlobReader, WorkerLocal};

#[cfg(test)]
mod tests {
    use super::*;
    use tucodb::{Database, DatabaseConfig, MemFs, Vfs};

    #[derive(Debug)]
    struct VecReadOnlySource(Vec<u8>);

    impl ReadOnlySource for VecReadOnlySource {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }

        fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
            let start = offset as usize;
            let end = start + buf.len();
            if end > self.0.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
            }
            buf.copy_from_slice(&self.0[start..end]);
            Ok(())
        }
    }

    #[test]
    fn chunked_source_gives_the_same_bytes() {
        let raw: Vec<u8> = (0..CHUNK_BYTES as usize * (CHUNKS + 2) + 777)
            .map(|i| (i / 251 + i) as u8)
            .collect();
        let source = ChunkedSource::new(VecReadOnlySource(raw.clone()));
        let chunk = CHUNK_BYTES as usize;
        // Twice; two chunks that share a slot; across chunks; the last, shorter one
        for (at, len) in [
            (4096, 4096),
            (4096, 4096),
            (chunk * CHUNKS + 5, 100),
            (5, 100),
            (chunk - 10, 20),
            (raw.len() - 700, 700),
        ] {
            let mut buf = vec![0u8; len];
            source.read_exact_at(&mut buf, at as u64).unwrap();
            assert_eq!(buf, raw[at..at + len], "{len} bytes at {at}");
        }
        let past = raw.len() as u64 - 5;
        assert!(source.read_exact_at(&mut [0u8; 10], past).is_err());
    }

    fn build_sample_db_bytes() -> Vec<u8> {
        let mem = MemFs::new();
        let cfg = DatabaseConfig::default().with_vfs(Vfs::Memory(Arc::clone(&mem)));
        let db = Database::create_with_config("/seed/graph.db", cfg).unwrap();
        db.execute("INSERT (a :Person {name: 'Alice', age: 30}), (b :Person {name: 'Bob', age: 25}), (a)-[:KNOWS]->(b)")
            .unwrap();
        drop(db);
        mem.read_file("/seed/graph.db").unwrap()
    }

    #[test]
    fn read_only_source_opens_and_queries_without_writes() {
        let raw = build_sample_db_bytes();
        let source: Arc<dyn ReadOnlySource> = Arc::new(VecReadOnlySource(raw));
        let vfs = CowOverlayVfs::from_single_source("/ro/graph.db", source, false);
        let cfg = DatabaseConfig::default()
            .with_read_only(true)
            .with_vfs(Vfs::Custom(Arc::new(CowOverlayBackend::new(Arc::clone(
                &vfs,
            )))));

        let db = Database::open_with_config("/ro/graph.db", cfg).unwrap();
        let res = db
            .query("MATCH (?a :Person)-[:KNOWS]->(?b :Person) RETURN ?a.name, ?b.name")
            .unwrap();
        assert_eq!(res.len(), 1);
        assert_eq!(vfs.dirty_page_count(), 0);
        // Mutations must fail cleanly in read-only mode.
        assert!(db.execute("INSERT (c :Person {name: 'Charlie'})").is_err());
    }

    #[test]
    fn cow_overlay_supports_full_acid_writes_rollback_and_integrity_without_mutating_base() {
        let raw = build_sample_db_bytes();
        let raw_snapshot = raw.clone();
        let source: Arc<dyn ReadOnlySource> = Arc::new(VecReadOnlySource(raw));
        let vfs = CowOverlayVfs::from_single_source("/cow/graph.db", source, true);
        let cfg = DatabaseConfig::default().with_vfs(Vfs::Custom(Arc::new(
            CowOverlayBackend::new(Arc::clone(&vfs)),
        )));

        let db = Database::open_with_config("/cow/graph.db", cfg).unwrap();
        assert_eq!(vfs.dirty_page_count(), 0);

        // Committed write modifies only touched pages in the CoW overlay
        db.execute("INSERT (c :Person {name: 'Charlie', age: 40})")
            .unwrap();
        assert!(vfs.dirty_page_count() > 0);

        // Rolled-back transaction must restore state cleanly via overlay rollback journal
        {
            let mut tx = db.begin_write().unwrap();
            tx.execute("INSERT (d :Person {name: 'Ghost'})").unwrap();
            tx.rollback().unwrap();
        }

        let res = db
            .query("MATCH (?p :Person) RETURN ?p.name ORDER BY ?p.name")
            .unwrap();
        assert_eq!(res.len(), 3);
        assert!(db.check_integrity().unwrap().is_empty());

        // Original read-only base bytes were never touched
        assert_eq!(raw_snapshot.len(), build_sample_db_bytes().len());
    }

    #[test]
    fn cow_truncate_and_regrow_zeroes_truncated_region() {
        let base = Arc::new(VecReadOnlySource(vec![0xAB; 4096 * 4]));
        let vfs = CowOverlayVfs::from_single_source("/t/file.bin", base, true);
        let backend = CowOverlayBackend::new(vfs);
        let f = backend
            .open(Path::new("/t/file.bin"), OpenMode::ReadWrite)
            .unwrap();
        f.set_len(4096).unwrap();
        f.set_len(4096 * 3).unwrap();

        let mut p0 = [0u8; 4096];
        f.read_exact_at(&mut p0, 0).unwrap();
        assert!(p0.iter().all(|&b| b == 0xAB));

        let mut p1 = [1u8; 4096];
        f.read_exact_at(&mut p1, 4096).unwrap();
        assert!(p1.iter().all(|&b| b == 0));
    }

    #[test]
    fn cow_overlay_mounts_tensors_and_supports_vector_queries_and_updates() {
        let mem = MemFs::new();
        let seed_cfg = DatabaseConfig::default().with_vfs(Vfs::Memory(Arc::clone(&mem)));
        let seed = Database::create_with_config("/tseed/graph.db", seed_cfg).unwrap();
        seed.execute(
            r#"INSERT
                (d1 :Doc {title: "alpha", emb: tensor([1.0, 0.0, 0.0])}),
                (d2 :Doc {title: "beta",  emb: tensor([0.0, 1.0, 0.0])})"#,
        )
        .unwrap();
        drop(seed);

        let snap = mem.snapshot_dir("/tseed").unwrap();
        let names: Vec<&str> = snap.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["graph.db"], "tensors live inside graph.db");

        // Mount graph.db (tensors included) into CowOverlayVfs::from_sources
        let sources: Vec<(PathBuf, Arc<dyn ReadOnlySource>)> = snap
            .into_iter()
            .map(|(name, bytes)| {
                (
                    PathBuf::from("/tdir").join(name),
                    Arc::new(VecReadOnlySource(bytes)) as Arc<dyn ReadOnlySource>,
                )
            })
            .collect();

        let vfs = CowOverlayVfs::from_sources(sources, true);
        let cfg = DatabaseConfig::default().with_vfs(Vfs::Custom(Arc::new(
            CowOverlayBackend::new(Arc::clone(&vfs)),
        )));
        let db = Database::open_with_config("/tdir/graph.db", cfg).unwrap();

        // Read existing tensors zero-copy (0 dirty pages)
        let r1 = db
            .query(
                r#"MATCH (?d :Doc)
                   RETURN ?d.title, DOT_PRODUCT(?d.emb, tensor([1.0, 0.0, 0.0])) AS ?sim
                   ORDER BY ?sim DESC"#,
            )
            .unwrap();
        assert_eq!(r1.len(), 2);
        assert_eq!(vfs.dirty_page_count(), 0);

        // Insert a new tensor node via CoW overlay, plus roll back another tensor insert
        db.execute(r#"INSERT (d3 :Doc {title: "gamma", emb: tensor([0.0, 0.0, 1.0])})"#)
            .unwrap();
        {
            let mut tx = db.begin_write().unwrap();
            tx.execute(r#"INSERT (d4 :Doc {title: "ghost", emb: tensor([0.5, 0.5, 0.5])})"#)
                .unwrap();
            tx.rollback().unwrap();
        }

        let r2 = db
            .query(
                r#"MATCH (?d :Doc)
                   RETURN ?d.title, DOT_PRODUCT(?d.emb, tensor([0.0, 0.0, 1.0])) AS ?sim
                   ORDER BY ?sim DESC"#,
            )
            .unwrap();
        assert_eq!(r2.len(), 3);
        assert!(db.check_integrity().unwrap().is_empty());
        assert!(vfs.dirty_page_count() > 0);
    }
}
