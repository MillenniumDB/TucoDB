//! The storage engine's file layer.
//!
//! Every file the engine opens after creation (the main `.db` file, the rollback journal and the
//! tensor sidecars) goes through a [`Vfs`] and the [`DbFile`] handles it returns, never through
//! `std::fs` directly. [`Vfs::Os`] is a direct pass-through to `std::fs`. In test builds (and
//! with the `crash-sim` feature) [`Vfs::Sim`] runs on [`sim::SimFs`], an in-memory file system
//! that models what survives a crash (see `docs/crash_simulator_plan.md`). Both types are enums
//! so the `Os` path is a plain, inlinable call. The bulk importer builds new databases with
//! `std::fs` and is not covered.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::storage::file::{FileLockError, PositionedIo, try_lock_file};

#[cfg(any(test, feature = "crash-sim"))]
pub mod sim;

#[cfg(test)]
mod crash_tests;

/// A file system the storage engine runs on.
#[derive(Debug, Clone, Default)]
pub enum Vfs {
    /// The operating system's file system.
    #[default]
    Os,
    /// A simulated in-memory file system for crash tests.
    #[cfg(any(test, feature = "crash-sim"))]
    Sim(std::sync::Arc<sim::SimFs>),
}

impl PartialEq for Vfs {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Vfs::Os, Vfs::Os) => true,
            #[cfg(any(test, feature = "crash-sim"))]
            (Vfs::Sim(a), Vfs::Sim(b)) => std::sync::Arc::ptr_eq(a, b),
            #[cfg(any(test, feature = "crash-sim"))]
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
    /// Opens `path` in `mode`.
    pub fn open(&self, path: &Path, mode: OpenMode) -> io::Result<DbFile> {
        match self {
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
            Vfs::Os => path.exists(),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.exists(path),
        }
    }

    /// Whether `path` is an existing directory.
    pub fn is_dir(&self, path: &Path) -> bool {
        match self {
            Vfs::Os => path.is_dir(),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.is_dir(path),
        }
    }

    /// The length of the file at `path`.
    pub fn file_len(&self, path: &Path) -> io::Result<u64> {
        match self {
            Vfs::Os => fs::metadata(path).map(|m| m.len()),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.file_len(path),
        }
    }

    /// Reads the whole file at `path`.
    pub fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        match self {
            Vfs::Os => fs::read(path),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.read(path),
        }
    }

    /// Deletes the file at `path`. Not durable until [`Vfs::sync_dir`] on its directory.
    pub fn remove_file(&self, path: &Path) -> io::Result<()> {
        match self {
            Vfs::Os => fs::remove_file(path),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.remove_file(path),
        }
    }

    /// Creates `dir` and any missing parents.
    pub fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        match self {
            Vfs::Os => fs::create_dir_all(dir),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.create_dir_all(dir),
        }
    }

    /// The names of the entries in `dir`.
    pub fn read_dir_names(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        match self {
            Vfs::Os => fs::read_dir(dir)?
                .map(|e| e.map(|e| e.file_name()))
                .collect(),
            #[cfg(any(test, feature = "crash-sim"))]
            Vfs::Sim(fs) => fs.read_dir_names(dir),
        }
    }

    /// Makes the creation and removal of entries in `dir` durable. On Unix this syncs the
    /// directory; Windows has no directory handles to sync (NTFS journals its metadata).
    pub fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        match self {
            Vfs::Os => {
                #[cfg(test)]
                tests::OS_DIR_SYNCS.with(|d| d.borrow_mut().push(dir.to_path_buf()));
                #[cfg(unix)]
                File::open(dir)?.sync_all()?;
                #[cfg(not(unix))]
                let _ = dir;
                Ok(())
            }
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
    pub fn make_new_files_durable(&self, files: &[PathBuf], new_dirs: &[PathBuf]) -> io::Result<()> {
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
    Os(File),
    #[cfg(any(test, feature = "crash-sim"))]
    Sim(sim::SimFile),
}

impl DbFile {
    /// Reads exactly `buf.len()` bytes at `offset`.
    #[inline]
    pub fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        match self {
            DbFile::Os(f) => PositionedIo::read_exact_at(f, buf, offset),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.read_exact_at(buf, offset),
        }
    }

    /// Writes all of `buf` at `offset`.
    #[inline]
    pub fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        match self {
            DbFile::Os(f) => PositionedIo::write_all_at(f, buf, offset),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.write_all_at(buf, offset),
        }
    }

    /// Writes all of `buf` at the file's cursor and advances it (sequential appends).
    pub fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        match self {
            DbFile::Os(f) => {
                let mut f: &File = f;
                f.write_all(buf)
            }
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.write_all(buf),
        }
    }

    /// Makes the file's data (and its length) durable.
    pub fn sync_data(&self) -> io::Result<()> {
        match self {
            DbFile::Os(f) => f.sync_data(),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.sync(),
        }
    }

    /// Makes the file's data and metadata durable.
    pub fn sync_all(&self) -> io::Result<()> {
        match self {
            DbFile::Os(f) => f.sync_all(),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.sync(),
        }
    }

    /// Truncates or extends the file to `len` bytes.
    pub fn set_len(&self, len: u64) -> io::Result<()> {
        match self {
            DbFile::Os(f) => f.set_len(len),
            #[cfg(any(test, feature = "crash-sim"))]
            DbFile::Sim(f) => f.set_len(len),
        }
    }

    /// The file's current length.
    pub fn len(&self) -> io::Result<u64> {
        match self {
            DbFile::Os(f) => f.metadata().map(|m| m.len()),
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
            DbFile::Os(f) => try_lock_file(f, shared),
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
    use std::cell::RefCell;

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
        assert_eq!(new_dirs, [PathBuf::from("/data/a"), PathBuf::from("/data/a/b")]);
        vfs.create_dir_all(dir).unwrap();
        let files = [dir.join("graph.db"), dir.join("tensor_k0_node.vec")];
        for (i, f) in files.iter().enumerate() {
            vfs.open(f, OpenMode::ReadWriteCreate).unwrap().write_all_at(&[i as u8 + 1; 64], 0).unwrap();
        }

        let before = fs.crash_image(CrashPolicy::DropAll);
        assert!(!before.file_paths().contains(&files[0]), "nothing is durable yet");

        vfs.make_new_files_durable(&files, &new_dirs).unwrap();
        let after = fs.crash_image(CrashPolicy::DropAll);
        for (i, f) in files.iter().enumerate() {
            assert_eq!(after.contents(f).unwrap(), vec![i as u8 + 1; 64], "{}", f.display());
        }
    }
}
