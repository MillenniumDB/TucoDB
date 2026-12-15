#[cfg(feature = "os-fs")]
use std::fs::File;
use std::io;
#[cfg(feature = "os-fs")]
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

/// Name of the primary B+Tree/catalog database file inside a graph folder.
pub const MAIN_DB_FILENAME: &str = "graph.db";

/// Why a graph folder already holds a database, if it does: a non-empty main file
/// (`db_len` bytes), a rollback journal (replayed on open) or tensor sidecars (reused by
/// later tensor writes). New databases and imports go only into targets where this is `None`.
pub fn existing_database_reason(
    vfs: &crate::storage::vfs::Vfs,
    graph_dir: &Path,
    db_file_path: &Path,
    db_len: u64,
) -> io::Result<Option<String>> {
    let file_name = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.display().to_string())
    };
    if db_len > 0 {
        return Ok(Some(format!("{} is {} bytes", file_name(db_file_path), db_len)));
    }
    let journal = crate::storage::journal::journal_path_for(db_file_path);
    if vfs.exists(&journal) {
        return Ok(Some(format!("rollback journal {} exists", file_name(&journal))));
    }
    if vfs.is_dir(graph_dir) {
        for name in vfs.read_dir_names(graph_dir)? {
            if let Some(name) = name.to_str()
                && crate::storage::tensor_store::is_tensor_sidecar_name(name)
            {
                return Ok(Some(format!("tensor file {name} exists")));
            }
        }
    }
    Ok(None)
}

/// Resolves a graph folder (containing `graph.db`) or an explicit `.db` file path
/// into `(graph_dir, main_db_file)` using `vfs` to probe existing directories/files.
///
/// - Existing directory in `vfs` -> `(path, path.join("graph.db"))`
/// - Existing regular file in `vfs` -> `(path.parent(), path)`
/// - Non-existent path with `.db` extension -> `(path.parent(), path)`
/// - Non-existent path without `.db` extension -> `(path, path.join("graph.db"))`
pub fn resolve_graph_paths_in(vfs: &crate::storage::vfs::Vfs, path: &Path) -> (PathBuf, PathBuf) {
    if vfs.is_dir(path) {
        return (path.to_path_buf(), path.join(MAIN_DB_FILENAME));
    }
    if vfs.is_file(path) {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        return (dir, path.to_path_buf());
    }
    resolve_graph_paths_by_name(path)
}

fn resolve_graph_paths_by_name(path: &Path) -> (PathBuf, PathBuf) {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("db"))
    {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        return (dir, path.to_path_buf());
    }
    (path.to_path_buf(), path.join(MAIN_DB_FILENAME))
}

/// Resolves a graph folder (containing `graph.db`) or an explicit `.db` file path
/// into `(graph_dir, main_db_file)` on the operating system's file system (or by naming
/// rules alone when `os-fs` is disabled).
pub fn resolve_graph_paths(path: &Path) -> (PathBuf, PathBuf) {
    #[cfg(feature = "os-fs")]
    {
        resolve_graph_paths_in(&crate::storage::vfs::Vfs::Os, path)
    }
    #[cfg(not(feature = "os-fs"))]
    {
        resolve_graph_paths_by_name(path)
    }
}

/// Resolves a graph folder path strictly for CLI tools (`hupaludb query`, `hupaludb inspect`).
/// Requires `folder` to be an existing directory containing `graph.db`.
#[cfg(feature = "os-fs")]
pub fn resolve_existing_graph_folder(folder: &Path) -> io::Result<PathBuf> {
    if !folder.exists() {
        return Err(Error::new(
            ErrorKind::NotFound,
            format!("Graph folder '{}' does not exist", folder.display()),
        ));
    }
    if !folder.is_dir() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!(
                "'{}' is not a graph folder (expected a directory containing '{}')",
                folder.display(),
                MAIN_DB_FILENAME
            ),
        ));
    }
    let db_file = folder.join(MAIN_DB_FILENAME);
    if !db_file.is_file() {
        return Err(Error::new(
            ErrorKind::NotFound,
            format!(
                "Graph folder '{}' does not contain '{}'",
                folder.display(),
                MAIN_DB_FILENAME
            ),
        ));
    }
    Ok(db_file)
}

/// Cross-platform positioned read and write trait for database files.
#[cfg(feature = "os-fs")]
pub trait PositionedIo {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
    fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()>;
}

#[cfg(all(feature = "os-fs", windows))]
impl PositionedIo for File {
    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            let bytes_read = self.seek_read(buf, offset)?;
            if bytes_read == 0 {
                return Err(Error::new(
                    ErrorKind::UnexpectedEof,
                    "failed to fill whole buffer in seek_read",
                ));
            }
            buf = &mut buf[bytes_read..];
            offset += bytes_read as u64;
        }
        Ok(())
    }

    fn write_all_at(&self, mut buf: &[u8], mut offset: u64) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            let bytes_written = self.seek_write(buf, offset)?;
            if bytes_written == 0 {
                return Err(Error::new(
                    ErrorKind::WriteZero,
                    "failed to write whole buffer in seek_write",
                ));
            }
            buf = &buf[bytes_written..];
            offset += bytes_written as u64;
        }
        Ok(())
    }
}

#[cfg(all(feature = "os-fs", unix))]
impl PositionedIo for File {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        FileExt::read_exact_at(self, buf, offset)
    }

    fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        FileExt::write_all_at(self, buf, offset)
    }
}

#[cfg(all(feature = "os-fs", not(any(windows, unix))))]
impl PositionedIo for File {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = self.try_clone()?;
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(buf)
    }

    fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        use std::io::{Seek, SeekFrom, Write};
        let mut file = self.try_clone()?;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(buf)
    }
}

/// Result of attempting to acquire a non-blocking OS file lock.
#[derive(Debug)]
pub enum FileLockError {
    /// Another open handle holds a conflicting lock on the file.
    WouldBlock,
    /// An underlying OS I/O error occurred while attempting to lock the file.
    Io(io::Error),
}

/// Attempts to acquire a non-blocking OS-level file lock on `file`.
///
/// When `shared` is `true`, acquires a shared (reader) lock; otherwise acquires
/// an exclusive (writer) lock. The lock is released automatically by the OS
/// when `file` is closed.
#[cfg(all(feature = "os-fs", windows))]
pub fn try_lock_file(file: &File, shared: bool) -> Result<(), FileLockError> {
    use std::fs::TryLockError;

    let res = if shared {
        file.try_lock_shared()
    } else {
        file.try_lock()
    };
    match res {
        Ok(()) => Ok(()),
        Err(TryLockError::WouldBlock) => Err(FileLockError::WouldBlock),
        Err(TryLockError::Error(err)) => Err(FileLockError::Io(err)),
    }
}

#[cfg(all(feature = "os-fs", unix))]
pub fn try_lock_file(file: &File, shared: bool) -> Result<(), FileLockError> {
    use std::ffi::c_int;
    use std::os::fd::AsRawFd;

    const LOCK_SH: c_int = 1;
    const LOCK_EX: c_int = 2;
    const LOCK_NB: c_int = 4;

    unsafe extern "C" {
        fn flock(fd: c_int, operation: c_int) -> c_int;
    }

    let op = if shared { LOCK_SH } else { LOCK_EX } | LOCK_NB;
    let fd = file.as_raw_fd();

    loop {
        // SAFETY: `fd` is a valid open file descriptor borrowed from `file`,
        // and `flock` operates solely on the descriptor without dereferencing pointers.
        let rc = unsafe { flock(fd, op) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        match err.kind() {
            ErrorKind::Interrupted => continue,
            ErrorKind::WouldBlock => return Err(FileLockError::WouldBlock),
            _ => return Err(FileLockError::Io(err)),
        }
    }
}

#[cfg(all(feature = "os-fs", not(any(windows, unix))))]
pub fn try_lock_file(file: &File, shared: bool) -> Result<(), FileLockError> {
    use std::fs::TryLockError;

    let res = if shared {
        file.try_lock_shared()
    } else {
        file.try_lock()
    };
    match res {
        Ok(()) => Ok(()),
        Err(TryLockError::WouldBlock) => Err(FileLockError::WouldBlock),
        Err(TryLockError::Error(err)) => Err(FileLockError::Io(err)),
    }
}

#[cfg(all(test, feature = "os-fs"))]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use tempfile::NamedTempFile;

    #[test]
    fn try_lock_file_enforces_exclusive_and_shared_modes() {
        let tmp = NamedTempFile::new().unwrap();
        let path = tmp.path();

        // Exclusive lock blocks both another exclusive lock and a shared lock.
        {
            let f1 = OpenOptions::new().read(true).write(true).open(path).unwrap();
            try_lock_file(&f1, false).unwrap();

            let f2 = OpenOptions::new().read(true).write(true).open(path).unwrap();
            assert!(matches!(
                try_lock_file(&f2, false),
                Err(FileLockError::WouldBlock)
            ));

            let f3 = OpenOptions::new().read(true).open(path).unwrap();
            assert!(matches!(
                try_lock_file(&f3, true),
                Err(FileLockError::WouldBlock)
            ));
        }

        // After releasing exclusive lock, multiple shared locks coexist and block exclusive locks.
        {
            let r1 = OpenOptions::new().read(true).open(path).unwrap();
            try_lock_file(&r1, true).unwrap();

            let r2 = OpenOptions::new().read(true).open(path).unwrap();
            try_lock_file(&r2, true).unwrap();

            let w = OpenOptions::new().read(true).write(true).open(path).unwrap();
            assert!(matches!(
                try_lock_file(&w, false),
                Err(FileLockError::WouldBlock)
            ));
        }

        // After all shared locks drop, exclusive lock succeeds again.
        let w = OpenOptions::new().read(true).write(true).open(path).unwrap();
        try_lock_file(&w, false).unwrap();
    }
}
