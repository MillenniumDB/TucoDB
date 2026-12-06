use std::fs::File;
use std::io::{self, Error, ErrorKind};
use std::path::{Path, PathBuf};

/// Name of the primary B+Tree/catalog database file inside a graph folder.
pub const MAIN_DB_FILENAME: &str = "graph.db";

/// Resolves a graph folder (containing `graph.db`) or an explicit `.db` file path
/// into `(graph_dir, main_db_file)`.
///
/// - Existing directory -> `(path, path.join("graph.db"))`
/// - Existing regular file -> `(path.parent(), path)`
/// - Non-existent path with `.db` extension -> `(path.parent(), path)`
/// - Non-existent path without `.db` extension -> `(path, path.join("graph.db"))`
pub fn resolve_graph_paths(path: &Path) -> (PathBuf, PathBuf) {
    if path.is_dir() {
        return (path.to_path_buf(), path.join(MAIN_DB_FILENAME));
    }
    if path.is_file() {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        return (dir, path.to_path_buf());
    }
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

/// Resolves a graph folder path strictly for CLI tools (`rust-db query`, `rust-db inspect`).
/// Requires `folder` to be an existing directory containing `graph.db`.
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
pub trait PositionedIo {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
    fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()>;
}

#[cfg(windows)]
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

#[cfg(unix)]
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

#[cfg(not(any(windows, unix)))]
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
