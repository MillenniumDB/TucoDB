//! The storage engine's file layer.
//!
//! Every file the engine opens after creation (the main `.db` file and the rollback journal)
//! goes through a [`Vfs`] and the [`DbFile`] handles it returns, never through
//! `std::fs` directly.
//!
//! Built-in backends:
//! - `Vfs::Os` (requires the default `os-fs` feature): direct pass-through to `std::fs`.
//! - [`Vfs::Memory`]: lean in-memory file system ([`MemFs`]), suitable for WASM, ephemeral graphs,
//!   and snapshot import/export.
//! - [`Vfs::Custom`]: pluggable trait-based backend ([`VfsBackend`] / [`FileBackend`]), e.g. for
//!   browser OPFS `FileSystemSyncAccessHandle` pools.
//! - `Vfs::Sim` (test builds and the `crash-sim` feature): simulated crash-testing file system.

use std::ffi::OsString;
#[cfg(feature = "os-fs")]
use std::fs::{self, File, OpenOptions};
use std::io;
#[cfg(feature = "os-fs")]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::storage::file::FileLockError;
#[cfg(feature = "os-fs")]
use crate::storage::file::{PositionedIo, try_lock_file};

pub mod mem;
pub use mem::{MemFile, MemFs};

#[cfg(any(test, feature = "crash-sim"))]
pub mod sim;

#[cfg(all(test, feature = "os-fs"))]
mod crash_tests;

/// An open file handle provided by a custom [`VfsBackend`].
pub trait FileBackend: std::fmt::Debug + Send + Sync {
    /// Reads exactly `buf.len()` bytes starting at `offset`.
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;

    /// Writes all of `buf` starting at `offset`, extending the file if needed.
    fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()>;

    /// Appends `buf` at the file's sequential cursor and advances the cursor.
    fn write_all(&self, buf: &[u8]) -> io::Result<()>;

    /// Flushes file contents to durable storage.
    fn sync_data(&self) -> io::Result<()>;

    /// Flushes file contents and metadata to durable storage.
    fn sync_all(&self) -> io::Result<()>;

    /// Truncates or zero-extends the file to `len` bytes.
    fn set_len(&self, len: u64) -> io::Result<()>;

    /// Returns the current byte length of the file.
    fn len(&self) -> io::Result<u64>;

    /// Returns whether the file is currently zero bytes long.
    fn is_empty(&self) -> io::Result<bool> {
        Ok(self.len()? == 0)
    }

    /// Tries to acquire a non-blocking advisory lock (`shared = true` for readers, `false` for
    /// exclusive writers). Backends that enforce locking externally (e.g., via browser Web Locks)
    /// may leave the default no-op implementation.
    fn try_lock(&self, shared: bool) -> Result<(), FileLockError> {
        let _ = shared;
        Ok(())
    }
}

/// Pluggable synchronous virtual file system backend for [`Vfs::Custom`].
pub trait VfsBackend: std::fmt::Debug + Send + Sync {
    /// Opens `path` according to `mode`.
    fn open(&self, path: &Path, mode: OpenMode) -> io::Result<Box<dyn FileBackend>>;

    /// Returns whether `path` exists (as either a file or a directory).
    fn exists(&self, path: &Path) -> bool;

    /// Returns whether `path` is an existing directory.
    fn is_dir(&self, path: &Path) -> bool;

    /// Returns whether `path` is an existing regular file.
    fn is_file(&self, path: &Path) -> bool {
        self.exists(path) && !self.is_dir(path)
    }

    /// Returns the length in bytes of the file at `path`.
    fn file_len(&self, path: &Path) -> io::Result<u64>;

    /// Reads the entire file at `path`.
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;

    /// Removes the file at `path`.
    fn remove_file(&self, path: &Path) -> io::Result<()>;

    /// Atomically renames `from` to `to`, replacing `to` if it already exists.
    /// Default implementation copies bytes and removes `from` (overridden for atomic OS/memory renames).
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let bytes = self.read(from)?;
        let f = self.open(to, OpenMode::CreateTruncate)?;
        f.write_all_at(&bytes, 0)?;
        f.sync_all()?;
        drop(f);
        self.remove_file(from)
    }

    /// Creates `dir` and any missing parent directories.
    fn create_dir_all(&self, dir: &Path) -> io::Result<()>;

    /// Returns the entry names directly inside `dir`.
    fn read_dir_names(&self, dir: &Path) -> io::Result<Vec<OsString>>;

    /// Makes directory entry additions/removals in `dir` durable.
    fn sync_dir(&self, dir: &Path) -> io::Result<()>;
}

/// A file system the storage engine runs on.
#[derive(Debug, Clone)]
pub enum Vfs {
    /// The operating system's file system.
    #[cfg(feature = "os-fs")]
    Os,
    /// A lean in-memory file system (for WASM, ephemeral databases, and snapshots).
    Memory(Arc<MemFs>),
    /// A caller-supplied custom backend (e.g., browser OPFS `FileSystemSyncAccessHandle` pool).
    Custom(Arc<dyn VfsBackend>),
    /// A simulated in-memory file system for crash tests.
    #[cfg(any(test, feature = "crash-sim"))]
    Sim(Arc<sim::SimFs>),
}

#[allow(clippy::derivable_impls)]
impl Default for Vfs {
    fn default() -> Self {
        #[cfg(feature = "os-fs")]
        {
            Vfs::Os
        }
        #[cfg(not(feature = "os-fs"))]
        {
            Vfs::Memory(MemFs::new())
        }
    }
}

impl PartialEq for Vfs {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            #[cfg(feature = "os-fs")]
            (Vfs::Os, Vfs::Os) => true,
            (Vfs::Memory(a), Vfs::Memory(b)) => Arc::ptr_eq(a, b),
            (Vfs::Custom(a), Vfs::Custom(b)) => Arc::ptr_eq(a, b),
            #[cfg(any(test, feature = "crash-sim"))]
            (Vfs::Sim(a), Vfs::Sim(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Eq for Vfs {}

/// How [`Vfs::open`] opens a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    /// Read-only; the file must exist.
    Read,
    /// Read and write; the file must exist.
    ReadWrite,
    /// Read and write; created empty if missing, kept as is otherwise.
    ReadWriteCreate,
    /// Read and write; created if missing, truncated to zero bytes otherwise.
    CreateTruncate,
}

impl Vfs {
    /// Creates a [`Vfs::Memory`] backed by a fresh empty [`MemFs`].
    pub fn memory() -> Self {
        Vfs::Memory(MemFs::new())
    }

    /// Creates a [`Vfs::Custom`] wrapping `backend`.
    pub fn custom<B: VfsBackend + 'static>(backend: B) -> Self {
        Vfs::Custom(Arc::new(backend))
    }

    /// Opens `path` in `mode`.
    pub fn open(&self, path: &Path, mode: OpenMode) -> io::Result<DbFile> {
        match self {
            #[cfg(feature = "os-fs")]
            Vfs::Os => {
                let mut opts = OpenOptions::new();
                opts.read(true);
                match mode {
                    OpenMode::Read => {}
                    OpenMode::ReadWrite => {
                        opts.write(true);
                    }
                    OpenMode::ReadWriteCreate => {
                        opts.write(true).create(true).truncate(false);
                    }
                    OpenMode::CreateTruncate => {
                        opts.write(true).create(true).truncate(true);
                    }
                }
                opts.open(path).map(DbFile::Os)
            }
            Vfs::Memory(fs) => {
                let (create, truncate, writable) = match mode {
                    OpenMode::Read => (false, false, false),
                    OpenMode::ReadWrite => (false, false, true),
                    OpenMode::ReadWriteCreate => (true, false, true),
                    OpenMode::CreateTruncate => (true, true, true),
                };
                fs.open(path, create, truncate, writable)
                    .map(DbFile::Memory)
            }
            Vfs::Custom(backend) => backend.open(path, mode).map(DbFile::Custom),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => {
                let (create, truncate, writable) = match mode {
                    OpenMode::Read => (false, false, false),
                    OpenMode::ReadWrite => (false, false, true),
                    OpenMode::ReadWriteCreate => (true, false, true),
                    OpenMode::CreateTruncate => (true, true, true),
                };
                fs.open(path, create, truncate, writable).map(DbFile::Sim)
            }
        }
    }

    /// Whether `path` exists (file or directory).
    pub fn exists(&self, path: &Path) -> bool {
        match self {
            #[cfg(feature = "os-fs")]
            Vfs::Os => path.exists(),
            Vfs::Memory(fs) => fs.exists(path),
            Vfs::Custom(backend) => backend.exists(path),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.exists(path),
        }
    }

    /// Whether `path` is an existing directory.
    pub fn is_dir(&self, path: &Path) -> bool {
        match self {
            #[cfg(feature = "os-fs")]
            Vfs::Os => path.is_dir(),
            Vfs::Memory(fs) => fs.is_dir(path),
            Vfs::Custom(backend) => backend.is_dir(path),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.is_dir(path),
        }
    }

    /// Whether `path` is an existing regular file.
    pub fn is_file(&self, path: &Path) -> bool {
        match self {
            #[cfg(feature = "os-fs")]
            Vfs::Os => path.is_file(),
            Vfs::Memory(fs) => fs.is_file(path),
            Vfs::Custom(backend) => backend.is_file(path),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.exists(path) && !fs.is_dir(path),
        }
    }

    /// The length of the file at `path`.
    pub fn file_len(&self, path: &Path) -> io::Result<u64> {
        match self {
            #[cfg(feature = "os-fs")]
            Vfs::Os => fs::metadata(path).map(|m| m.len()),
            Vfs::Memory(fs) => fs.file_len(path),
            Vfs::Custom(backend) => backend.file_len(path),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.file_len(path),
        }
    }

    /// Reads the whole file at `path`.
    pub fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        match self {
            #[cfg(feature = "os-fs")]
            Vfs::Os => fs::read(path),
            Vfs::Memory(fs) => fs.read(path),
            Vfs::Custom(backend) => backend.read(path),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.read(path),
        }
    }

    /// Deletes the file at `path`. Not durable until [`Vfs::sync_dir`] on its directory.
    pub fn remove_file(&self, path: &Path) -> io::Result<()> {
        match self {
            #[cfg(feature = "os-fs")]
            Vfs::Os => fs::remove_file(path),
            Vfs::Memory(fs) => fs.remove_file(path),
            Vfs::Custom(backend) => backend.remove_file(path),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.remove_file(path),
        }
    }

    /// Renames `from` to `to`, replacing `to` if it exists. Not durable until [`Vfs::sync_dir`]
    /// on the parent directory.
    pub fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        match self {
            #[cfg(feature = "os-fs")]
            Vfs::Os => fs::rename(from, to),
            Vfs::Memory(fs) => fs.rename(from, to),
            Vfs::Custom(backend) => backend.rename(from, to),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.rename(from, to),
        }
    }

    /// Creates `dir` and any missing parents.
    pub fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        match self {
            #[cfg(feature = "os-fs")]
            Vfs::Os => fs::create_dir_all(dir),
            Vfs::Memory(fs) => fs.create_dir_all(dir),
            Vfs::Custom(backend) => backend.create_dir_all(dir),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.create_dir_all(dir),
        }
    }

    /// The names of the entries in `dir`.
    pub fn read_dir_names(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        match self {
            #[cfg(feature = "os-fs")]
            Vfs::Os => fs::read_dir(dir)?
                .map(|e| e.map(|e| e.file_name()))
                .collect(),
            Vfs::Memory(fs) => fs.read_dir_names(dir),
            Vfs::Custom(backend) => backend.read_dir_names(dir),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.read_dir_names(dir),
        }
    }

    /// Makes the creation and removal of entries in `dir` durable. On Unix this syncs the
    /// directory; Windows has no directory handles to sync (NTFS journals its metadata).
    pub fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        match self {
            #[cfg(feature = "os-fs")]
            Vfs::Os => {
                #[cfg(test)]
                tests::OS_DIR_SYNCS.with(|d| d.borrow_mut().push(dir.to_path_buf()));
                #[cfg(unix)]
                File::open(dir)?.sync_all()?;
                #[cfg(not(unix))]
                let _ = dir;
                Ok(())
            }
            Vfs::Memory(_) => Ok(()),
            Vfs::Custom(backend) => backend.sync_dir(dir),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.sync_dir(dir),
        }
    }

    /// Syncs the directory containing `path` (`.` for a bare file name).
    pub fn sync_parent_dir(&self, path: &Path) -> io::Result<()> {
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        self.sync_dir(dir)
    }

    /// The folders that creating `dir` would create (it and its missing ancestors),
    /// outermost first. Pass them to [`Self::make_new_files_durable`] afterwards.
    pub fn missing_dirs(&self, dir: &Path) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = dir
            .ancestors()
            .filter(|d| !d.as_os_str().is_empty())
            .take_while(|d| !self.exists(d))
            .map(Path::to_path_buf)
            .collect();
        dirs.reverse();
        dirs
    }

    /// Makes newly written files durable, entries included: syncs each file's contents, then
    /// the directories holding them, then the parent of each folder in `new_dirs` (as
    /// returned by [`Self::missing_dirs`] before they were created). Without the directory
    /// syncs a power loss can take new files away, and with a new folder everything in it.
    pub fn make_new_files_durable(
        &self,
        files: &[PathBuf],
        new_dirs: &[PathBuf],
    ) -> io::Result<()> {
        let mut dirs: Vec<&Path> = Vec::new();
        for file in files {
            self.open(file, OpenMode::ReadWrite)?.sync_all()?;
            let dir = match file.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => Path::new("."),
            };
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        for dir in dirs {
            self.sync_dir(dir)?;
        }
        for dir in new_dirs {
            self.sync_parent_dir(dir)?;
        }
        Ok(())
    }
}

/// An open file of a [`Vfs`].
#[derive(Debug)]
pub enum DbFile {
    #[cfg(feature = "os-fs")]
    Os(File),
    Memory(MemFile),
    Custom(Box<dyn FileBackend>),
    #[cfg(any(test, feature = "crash-sim"))]
    Sim(sim::SimFile),
}

impl DbFile {
    /// Reads exactly `buf.len()` bytes at `offset`.
    #[inline]
    pub fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        match self {
            #[cfg(feature = "os-fs")]
            DbFile::Os(f) => PositionedIo::read_exact_at(f, buf, offset),
            DbFile::Memory(f) => f.read_exact_at(buf, offset),
            DbFile::Custom(f) => f.read_exact_at(buf, offset),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.read_exact_at(buf, offset),
        }
    }

    /// Writes all of `buf` at `offset`.
    #[inline]
    pub fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        match self {
            #[cfg(feature = "os-fs")]
            DbFile::Os(f) => PositionedIo::write_all_at(f, buf, offset),
            DbFile::Memory(f) => f.write_all_at(buf, offset),
            DbFile::Custom(f) => f.write_all_at(buf, offset),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.write_all_at(buf, offset),
        }
    }

    /// Writes all of `buf` at the file's cursor and advances it (sequential appends).
    pub fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        match self {
            #[cfg(feature = "os-fs")]
            DbFile::Os(f) => {
                let mut f: &File = f;
                f.write_all(buf)
            }
            DbFile::Memory(f) => f.write_all(buf),
            DbFile::Custom(f) => f.write_all(buf),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.write_all(buf),
        }
    }

    /// Makes the file's data (and its length) durable.
    pub fn sync_data(&self) -> io::Result<()> {
        match self {
            #[cfg(feature = "os-fs")]
            DbFile::Os(f) => f.sync_data(),
            DbFile::Memory(_) => Ok(()),
            DbFile::Custom(f) => f.sync_data(),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.sync(),
        }
    }

    /// Makes the file's data and metadata durable.
    pub fn sync_all(&self) -> io::Result<()> {
        match self {
            #[cfg(feature = "os-fs")]
            DbFile::Os(f) => f.sync_all(),
            DbFile::Memory(_) => Ok(()),
            DbFile::Custom(f) => f.sync_all(),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.sync(),
        }
    }

    /// Truncates or extends the file to `len` bytes.
    pub fn set_len(&self, len: u64) -> io::Result<()> {
        match self {
            #[cfg(feature = "os-fs")]
            DbFile::Os(f) => f.set_len(len),
            DbFile::Memory(f) => f.set_len(len),
            DbFile::Custom(f) => f.set_len(len),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.set_len(len),
        }
    }

    /// The file's current length.
    pub fn len(&self) -> io::Result<u64> {
        match self {
            #[cfg(feature = "os-fs")]
            DbFile::Os(f) => f.metadata().map(|m| m.len()),
            DbFile::Memory(f) => f.len(),
            DbFile::Custom(f) => f.len(),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.len(),
        }
    }

    /// Whether the file has no bytes.
    pub fn is_empty(&self) -> io::Result<bool> {
        Ok(self.len()? == 0)
    }

    /// Tries to take an advisory lock without blocking: shared for readers, exclusive for
    /// writers. Released when the file is closed.
    pub fn try_lock(&self, shared: bool) -> Result<(), FileLockError> {
        match self {
            #[cfg(feature = "os-fs")]
            DbFile::Os(f) => try_lock_file(f, shared),
            DbFile::Memory(f) => f.try_lock(shared),
            DbFile::Custom(f) => f.try_lock(shared),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(_) => {
                // Locks only matter between processes; a simulated file system has one.
                let _ = shared;
                Ok(())
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::storage::vfs::sim::{CrashPolicy, SimFs};
    #[cfg(feature = "os-fs")]
    use std::cell::RefCell;

    #[cfg(feature = "os-fs")]
    thread_local! {
        /// Directories `Vfs::Os` synced on this thread, in order.
        pub(crate) static OS_DIR_SYNCS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    }

    /// S11: new files in new folders survive a power loss once `make_new_files_durable` ran,
    /// and not before.
    #[test]
    fn new_files_in_new_folders_survive_power_loss() {
        let fs = SimFs::new();
        let vfs = Vfs::Sim(fs.clone());
        vfs.create_dir_all(Path::new("/data")).unwrap();
        vfs.sync_dir(Path::new("/")).unwrap();
        let dir = Path::new("/data/a/b");
        let new_dirs = vfs.missing_dirs(dir);
        assert_eq!(
            new_dirs,
            [PathBuf::from("/data/a"), PathBuf::from("/data/a/b")]
        );
        vfs.create_dir_all(dir).unwrap();
        let files = [dir.join("graph.db"), dir.join("other.bin")];
        for (i, f) in files.iter().enumerate() {
            vfs.open(f, OpenMode::ReadWriteCreate)
                .unwrap()
                .write_all_at(&[i as u8 + 1; 64], 0)
                .unwrap();
        }

        let before = fs.crash_image(CrashPolicy::DropAll);
        assert!(
            !before.file_paths().contains(&files[0]),
            "nothing is durable yet"
        );

        vfs.make_new_files_durable(&files, &new_dirs).unwrap();
        let after = fs.crash_image(CrashPolicy::DropAll);
        for (i, f) in files.iter().enumerate() {
            assert_eq!(
                after.contents(f).unwrap(),
                vec![i as u8 + 1; 64],
                "{}",
                f.display()
            );
        }
    }
}
