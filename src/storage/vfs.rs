//! The storage engine's file layer.
//!
//! Every file the engine opens after creation (the main `.db` file, the rollback journal and the
//! tensor sidecars) goes through a [`Vfs`] and the [`DbFile`] handles it returns, never through
//! `std::fs` directly. Today the only backend is [`Vfs::Os`], a direct pass-through to
//! `std::fs`; a simulated in-memory file system for crash testing is planned as a second arm
//! (see `docs/crash_simulator_plan.md`). Both types are enums so the `Os` path is a plain,
//! inlinable call. The bulk importer builds new databases with `std::fs` and is not covered.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use crate::storage::file::{FileLockError, PositionedIo, try_lock_file};

/// A file system the storage engine runs on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Vfs {
    /// The operating system's file system.
    #[default]
    Os,
}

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
        }
    }

    /// Whether `path` exists (file or directory).
    pub fn exists(&self, path: &Path) -> bool {
        match self {
            Vfs::Os => path.exists(),
        }
    }

    /// Whether `path` is an existing directory.
    pub fn is_dir(&self, path: &Path) -> bool {
        match self {
            Vfs::Os => path.is_dir(),
        }
    }

    /// The length of the file at `path`.
    pub fn file_len(&self, path: &Path) -> io::Result<u64> {
        match self {
            Vfs::Os => fs::metadata(path).map(|m| m.len()),
        }
    }

    /// Reads the whole file at `path`.
    pub fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        match self {
            Vfs::Os => fs::read(path),
        }
    }

    /// Deletes the file at `path`. Not durable until [`Vfs::sync_dir`] on its directory.
    pub fn remove_file(&self, path: &Path) -> io::Result<()> {
        match self {
            Vfs::Os => fs::remove_file(path),
        }
    }

    /// Creates `dir` and any missing parents.
    pub fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        match self {
            Vfs::Os => fs::create_dir_all(dir),
        }
    }

    /// The names of the entries in `dir`.
    pub fn read_dir_names(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        match self {
            Vfs::Os => fs::read_dir(dir)?
                .map(|e| e.map(|e| e.file_name()))
                .collect(),
        }
    }

    /// Makes the creation and removal of entries in `dir` durable. On Unix this syncs the
    /// directory; Windows has no directory handles to sync (NTFS journals its metadata).
    pub fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        match self {
            Vfs::Os => {
                #[cfg(unix)]
                File::open(dir)?.sync_all()?;
                #[cfg(not(unix))]
                let _ = dir;
                Ok(())
            }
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
}

/// An open file of a [`Vfs`].
#[derive(Debug)]
pub enum DbFile {
    Os(File),
}

impl DbFile {
    /// Reads exactly `buf.len()` bytes at `offset`.
    #[inline]
    pub fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        match self {
            DbFile::Os(f) => PositionedIo::read_exact_at(f, buf, offset),
        }
    }

    /// Writes all of `buf` at `offset`.
    #[inline]
    pub fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        match self {
            DbFile::Os(f) => PositionedIo::write_all_at(f, buf, offset),
        }
    }

    /// Writes all of `buf` at the file's cursor and advances it (sequential appends).
    pub fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        match self {
            DbFile::Os(f) => {
                let mut f: &File = f;
                f.write_all(buf)
            }
        }
    }

    /// Makes the file's data (and its length) durable.
    pub fn sync_data(&self) -> io::Result<()> {
        match self {
            DbFile::Os(f) => f.sync_data(),
        }
    }

    /// Makes the file's data and metadata durable.
    pub fn sync_all(&self) -> io::Result<()> {
        match self {
            DbFile::Os(f) => f.sync_all(),
        }
    }

    /// Truncates or extends the file to `len` bytes.
    pub fn set_len(&self, len: u64) -> io::Result<()> {
        match self {
            DbFile::Os(f) => f.set_len(len),
        }
    }

    /// The file's current length.
    pub fn len(&self) -> io::Result<u64> {
        match self {
            DbFile::Os(f) => f.metadata().map(|m| m.len()),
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
        }
    }
}
