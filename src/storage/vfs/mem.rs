//! Lean in-memory virtual file system for `Vfs::Memory`.
//!
//! Unlike `super::sim::SimFs` (which duplicates every file and records every operation to model
//! power-loss crashes), `MemFs` keeps a single mutable byte buffer per file behind an `Arc`, so
//! removed files (such as committed rollback journals) reclaim their memory immediately once all
//! open handles drop. It also enforces shared/exclusive advisory locks matching OS `flock`
//! semantics and provides snapshot import/export helpers for WASM and embedded hosts.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::storage::file::FileLockError;

#[derive(Debug, Default)]
struct MemInode {
    data: Vec<u8>,
    shared_locks: usize,
    exclusive_lock: bool,
}

#[derive(Debug, Clone)]
enum Entry {
    File(Arc<Mutex<MemInode>>),
    Dir,
}

#[derive(Debug, Default)]
struct State {
    entries: BTreeMap<PathBuf, Entry>,
}

/// Normalizes a virtual path by collapsing redundant `.` and trailing separators so lookups are
/// consistent regardless of how callers construct paths (e.g. `./graph.db` vs `graph.db`).
fn normalize_path(path: &Path) -> PathBuf {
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

fn lock_inode(inode: &Mutex<MemInode>) -> MutexGuard<'_, MemInode> {
    inode.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Thread-safe in-memory file system shared via `Arc` inside [`super::Vfs::Memory`].
#[derive(Debug, Default)]
pub struct MemFs {
    state: Mutex<State>,
}

impl MemFs {
    /// Creates a new empty in-memory file system.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes `bytes` into `path`, creating any missing parent directories automatically.
    /// Useful for loading a prebuilt `.db` file from memory or
    /// network bytes before calling `Database::open_with_config`.
    pub fn write_file(&self, path: impl AsRef<Path>, bytes: Vec<u8>) -> io::Result<()> {
        let norm = normalize_path(path.as_ref());
        if is_root(&norm) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot write file at root path",
            ));
        }
        let parent = parent_of(&norm);
        if !is_root(&parent) {
            self.create_dir_all(&parent)?;
        }
        let mut st = self.lock();
        match st.entries.get(&norm) {
            Some(Entry::Dir) => {
                return Err(io::Error::new(
                    io::ErrorKind::IsADirectory,
                    format!("{} is a directory", norm.display()),
                ));
            }
            Some(Entry::File(inode)) => {
                lock_inode(inode).data = bytes;
            }
            None => {
                let inode = Arc::new(Mutex::new(MemInode {
                    data: bytes,
                    shared_locks: 0,
                    exclusive_lock: false,
                }));
                st.entries.insert(norm, Entry::File(inode));
            }
        }
        Ok(())
    }

    /// Reads the entire contents of `path`.
    pub fn read_file(&self, path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        self.read(path.as_ref())
    }

    /// Returns sorted paths of all files currently stored in this file system.
    pub fn list_files(&self) -> Vec<PathBuf> {
        let st = self.lock();
        st.entries
            .iter()
            .filter(|(_, e)| matches!(e, Entry::File(_)))
            .map(|(p, _)| p.clone())
            .collect()
    }

    /// Snapshots all regular files directly inside `dir` as `(file_name, bytes)` pairs.
    /// Useful for exporting a database folder (`graph.db`) from WASM.
    pub fn snapshot_dir(&self, dir: impl AsRef<Path>) -> io::Result<Vec<(String, Vec<u8>)>> {
        let norm_dir = normalize_path(dir.as_ref());
        let st = self.lock();
        if !is_root(&norm_dir) && !matches!(st.entries.get(&norm_dir), Some(Entry::Dir)) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("directory {} does not exist", norm_dir.display()),
            ));
        }
        let mut out = Vec::new();
        for (path, entry) in &st.entries {
            if let Entry::File(inode) = entry
                && parent_of(path) == norm_dir
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
            {
                out.push((name.to_string(), lock_inode(inode).data.clone()));
            }
        }
        Ok(out)
    }

    // ---- operations behind `Vfs::Memory` ----

    pub(crate) fn open(
        &self,
        path: &Path,
        create: bool,
        truncate: bool,
        writable: bool,
    ) -> io::Result<MemFile> {
        let norm = normalize_path(path);
        let mut st = self.lock();
        let inode = match st.entries.get(&norm) {
            Some(Entry::File(inode)) => {
                if truncate {
                    lock_inode(inode).data.clear();
                }
                Arc::clone(inode)
            }
            Some(Entry::Dir) => {
                return Err(io::Error::new(
                    io::ErrorKind::IsADirectory,
                    format!("{} is a directory", norm.display()),
                ));
            }
            None if create => {
                let parent = parent_of(&norm);
                if !is_root(&parent) && !matches!(st.entries.get(&parent), Some(Entry::Dir)) {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("parent directory {} does not exist", parent.display()),
                    ));
                }
                let inode = Arc::new(Mutex::new(MemInode::default()));
                st.entries.insert(norm, Entry::File(Arc::clone(&inode)));
                inode
            }
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("file {} does not exist", norm.display()),
                ));
            }
        };

        Ok(MemFile {
            inode,
            writable,
            cursor: Mutex::new(0),
            lock_mode: Mutex::new(None),
        })
    }

    pub(crate) fn exists(&self, path: &Path) -> bool {
        let norm = normalize_path(path);
        is_root(&norm) || self.lock().entries.contains_key(&norm)
    }

    pub(crate) fn is_dir(&self, path: &Path) -> bool {
        let norm = normalize_path(path);
        is_root(&norm) || matches!(self.lock().entries.get(&norm), Some(Entry::Dir))
    }

    pub(crate) fn is_file(&self, path: &Path) -> bool {
        let norm = normalize_path(path);
        matches!(self.lock().entries.get(&norm), Some(Entry::File(_)))
    }

    pub(crate) fn file_len(&self, path: &Path) -> io::Result<u64> {
        let norm = normalize_path(path);
        let st = self.lock();
        match st.entries.get(&norm) {
            Some(Entry::File(inode)) => Ok(lock_inode(inode).data.len() as u64),
            Some(Entry::Dir) => Ok(0),
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("path {} does not exist", norm.display()),
            )),
        }
    }

    pub(crate) fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let norm = normalize_path(path);
        let st = self.lock();
        match st.entries.get(&norm) {
            Some(Entry::File(inode)) => Ok(lock_inode(inode).data.clone()),
            _ => Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("file {} does not exist", norm.display()),
            )),
        }
    }

    pub(crate) fn remove_file(&self, path: &Path) -> io::Result<()> {
        let norm = normalize_path(path);
        let mut st = self.lock();
        match st.entries.get(&norm) {
            Some(Entry::File(_)) => {
                st.entries.remove(&norm);
                Ok(())
            }
            Some(Entry::Dir) => Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                format!("{} is a directory", norm.display()),
            )),
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("file {} does not exist", norm.display()),
            )),
        }
    }

    pub(crate) fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let norm_from = normalize_path(from);
        let norm_to = normalize_path(to);
        let mut st = self.lock();
        match st.entries.get(&norm_from) {
            Some(Entry::File(_)) => {}
            Some(Entry::Dir) => {
                return Err(io::Error::new(
                    io::ErrorKind::IsADirectory,
                    format!("{} is a directory", norm_from.display()),
                ));
            }
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("file {} does not exist", norm_from.display()),
                ));
            }
        }
        if matches!(st.entries.get(&norm_to), Some(Entry::Dir)) {
            return Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                format!("{} is a directory", norm_to.display()),
            ));
        }
        let entry = st.entries.remove(&norm_from).unwrap();
        st.entries.insert(norm_to, entry);
        Ok(())
    }

    pub(crate) fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        let norm = normalize_path(dir);
        if is_root(&norm) {
            return Ok(());
        }
        let mut st = self.lock();
        let mut missing: Vec<PathBuf> = norm
            .ancestors()
            .take_while(|a| !is_root(a))
            .filter(|a| !st.entries.contains_key(*a))
            .map(Path::to_path_buf)
            .collect();
        missing.reverse();
        for a in missing {
            st.entries.insert(a, Entry::Dir);
        }
        match st.entries.get(&norm) {
            Some(Entry::File(_)) => Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} is an existing file", norm.display()),
            )),
            _ => Ok(()),
        }
    }

    pub(crate) fn read_dir_names(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        let norm = normalize_path(dir);
        let st = self.lock();
        if !is_root(&norm) && !matches!(st.entries.get(&norm), Some(Entry::Dir)) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("directory {} does not exist", norm.display()),
            ));
        }
        Ok(st
            .entries
            .keys()
            .filter(|p| parent_of(p) == norm)
            .filter_map(|p| p.file_name().map(|n| n.to_os_string()))
            .collect())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockMode {
    Shared,
    Exclusive,
}

/// An open file handle backed by [`MemFs`].
#[derive(Debug)]
pub struct MemFile {
    inode: Arc<Mutex<MemInode>>,
    writable: bool,
    cursor: Mutex<u64>,
    lock_mode: Mutex<Option<LockMode>>,
}

impl MemFile {
    fn check_writable(&self) -> io::Result<()> {
        if self.writable {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "file opened read-only",
            ))
        }
    }

    pub(crate) fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let start = usize::try_from(offset).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "offset exceeds addressable memory",
            )
        })?;
        let end = start.checked_add(buf.len()).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "read range overflows usize")
        })?;
        let inode = lock_inode(&self.inode);
        if end > inode.data.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "read past end of in-memory file",
            ));
        }
        buf.copy_from_slice(&inode.data[start..end]);
        Ok(())
    }

    pub(crate) fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        self.check_writable()?;
        let start = usize::try_from(offset).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "offset exceeds addressable memory",
            )
        })?;
        let end = start.checked_add(buf.len()).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "write range overflows usize")
        })?;
        let mut inode = lock_inode(&self.inode);
        if inode.data.len() < end {
            inode.data.resize(end, 0);
        }
        inode.data[start..end].copy_from_slice(buf);
        Ok(())
    }

    pub(crate) fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        self.check_writable()?;
        let mut cur = self.cursor.lock().unwrap_or_else(PoisonError::into_inner);
        self.write_all_at(buf, *cur)?;
        *cur = cur.saturating_add(buf.len() as u64);
        Ok(())
    }

    pub(crate) fn set_len(&self, len: u64) -> io::Result<()> {
        self.check_writable()?;
        let new_len = usize::try_from(len).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "length exceeds addressable memory",
            )
        })?;
        lock_inode(&self.inode).data.resize(new_len, 0);
        Ok(())
    }

    pub(crate) fn len(&self) -> io::Result<u64> {
        Ok(lock_inode(&self.inode).data.len() as u64)
    }

    pub(crate) fn try_lock(&self, shared: bool) -> Result<(), FileLockError> {
        let mut held = self
            .lock_mode
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let desired = if shared {
            LockMode::Shared
        } else {
            LockMode::Exclusive
        };
        if *held == Some(desired) {
            return Ok(());
        }
        let mut inode = lock_inode(&self.inode);
        match (held.as_ref(), desired) {
            (None, LockMode::Shared) => {
                if inode.exclusive_lock {
                    return Err(FileLockError::WouldBlock);
                }
                inode.shared_locks += 1;
            }
            (None, LockMode::Exclusive) => {
                if inode.exclusive_lock || inode.shared_locks > 0 {
                    return Err(FileLockError::WouldBlock);
                }
                inode.exclusive_lock = true;
            }
            (Some(LockMode::Shared), LockMode::Exclusive) => {
                if inode.exclusive_lock || inode.shared_locks > 1 {
                    return Err(FileLockError::WouldBlock);
                }
                inode.shared_locks -= 1;
                inode.exclusive_lock = true;
            }
            (Some(LockMode::Exclusive), LockMode::Shared) => {
                inode.exclusive_lock = false;
                inode.shared_locks += 1;
            }
            (Some(LockMode::Shared), LockMode::Shared)
            | (Some(LockMode::Exclusive), LockMode::Exclusive) => {}
        }
        *held = Some(desired);
        Ok(())
    }
}

impl Drop for MemFile {
    fn drop(&mut self) {
        let mode = *self
            .lock_mode
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(mode) = mode {
            let mut inode = lock_inode(&self.inode);
            match mode {
                LockMode::Shared => inode.shared_locks = inode.shared_locks.saturating_sub(1),
                LockMode::Exclusive => inode.exclusive_lock = false,
            }
        }
    }
}
