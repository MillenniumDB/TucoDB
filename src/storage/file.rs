#[cfg(feature = "os-fs")]
use std::fs::File;
use std::io;
#[cfg(feature = "os-fs")]
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

/// Name of the primary B+Tree/catalog database file inside a graph folder.
pub const MAIN_DB_FILENAME: &str = "graph.db";

/// Why a graph folder already holds a database, if it does: a non-empty main file
/// (`db_len` bytes) or a rollback journal (replayed on open). New databases and imports go
/// only into targets where this is `None`.
pub fn existing_database_reason(
    vfs: &crate::storage::vfs::Vfs,
    db_file_path: &Path,
    db_len: u64,
) -> io::Result<Option<String>> {
    let file_name = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.display().to_string())
    };
    if db_len > 0 {
        return Ok(Some(format!(
            "{} is {} bytes",
            file_name(db_file_path),
            db_len
        )));
    }
    let journal = crate::storage::journal::journal_path_for(db_file_path);
    if vfs.exists(&journal) {
        return Ok(Some(format!(
            "rollback journal {} exists",
            file_name(&journal)
        )));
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

/// Resolves a graph folder path strictly for CLI tools (`tucodb query`, `tucodb inspect`).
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
///
/// On Windows, locks are mandatory: a locked byte cannot be read or written through any other
/// handle. Locking the whole file would block the tensor scan's per-worker read handles, so
/// only [`WINDOWS_LOCK_OFFSET`] is locked, a byte the file never reaches. Database handles
/// still exclude each other as before (binaries that lock the whole file also cover it),
/// and reads and writes through other handles work, as with `flock` on Unix.
#[cfg(all(feature = "os-fs", windows))]
pub fn try_lock_file(file: &File, shared: bool) -> Result<(), FileLockError> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x1;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x2;
    const ERROR_LOCK_VIOLATION: i32 = 33;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut c_void,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LockFileEx(
            file: *mut c_void,
            flags: u32,
            reserved: u32,
            bytes_low: u32,
            bytes_high: u32,
            overlapped: *mut Overlapped,
        ) -> i32;
    }

    let mut flags = LOCKFILE_FAIL_IMMEDIATELY;
    if !shared {
        flags |= LOCKFILE_EXCLUSIVE_LOCK;
    }
    let mut overlapped = Overlapped {
        internal: 0,
        internal_high: 0,
        offset: WINDOWS_LOCK_OFFSET as u32,
        offset_high: (WINDOWS_LOCK_OFFSET >> 32) as u32,
        h_event: std::ptr::null_mut(),
    };
    // SAFETY: the handle is borrowed from `file`, which is open for the whole call, and
    // `overlapped` is a valid, zeroed OVERLAPPED that outlives the call. `std` files are
    // synchronous, so the call does not return before it completes.
    let ok = unsafe { LockFileEx(file.as_raw_handle(), flags, 0, 1, 0, &mut overlapped) };
    if ok != 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_LOCK_VIOLATION) {
        Err(FileLockError::WouldBlock)
    } else {
        Err(FileLockError::Io(err))
    }
}

/// The byte locked on Windows (see [`try_lock_file`]): far past the largest possible file
/// (2^31 pages of 4 KiB), so no data ever lives there.
#[cfg(all(feature = "os-fs", windows))]
pub const WINDOWS_LOCK_OFFSET: u64 = 1 << 62;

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
            let f1 = OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .unwrap();
            try_lock_file(&f1, false).unwrap();

            let f2 = OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .unwrap();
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

            let w = OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .unwrap();
            assert!(matches!(
                try_lock_file(&w, false),
                Err(FileLockError::WouldBlock)
            ));
        }

        // After all shared locks drop, exclusive lock succeeds again.
        let w = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        try_lock_file(&w, false).unwrap();
    }

    /// An exclusive lock does not block reads and writes through other handles of the same
    /// process (the tensor scan reads through one handle per worker).
    #[test]
    fn locked_file_stays_readable_through_other_handles() {
        let tmp = NamedTempFile::new().unwrap();
        let path = tmp.path();
        std::fs::write(path, [7u8; 8192]).unwrap();
        let owner = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        try_lock_file(&owner, false).unwrap();

        let other = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        let mut buf = [0u8; 4096];
        other.read_exact_at(&mut buf, 4096).unwrap();
        assert_eq!(buf, [7u8; 4096]);
        other.write_all_at(&[9u8; 16], 0).unwrap();
        owner.read_exact_at(&mut buf[..16], 0).unwrap();
        assert_eq!(&buf[..16], &[9u8; 16]);
    }

    /// Binaries that locked the whole file still exclude this lock, and the other way round.
    #[cfg(windows)]
    #[test]
    fn lock_conflicts_with_whole_file_locks() {
        let tmp = NamedTempFile::new().unwrap();
        let path = tmp.path();
        {
            let whole = OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .unwrap();
            whole.try_lock().unwrap();
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .unwrap();
            assert!(matches!(
                try_lock_file(&f, false),
                Err(FileLockError::WouldBlock)
            ));
            assert!(matches!(
                try_lock_file(&f, true),
                Err(FileLockError::WouldBlock)
            ));
        }
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        try_lock_file(&f, false).unwrap();
        let whole = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        assert!(whole.try_lock().is_err());
        assert!(whole.try_lock_shared().is_err());
    }
}
