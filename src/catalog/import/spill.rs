//! Temporary files that hold sort data while it does not fit in memory.
//!
//! On the operating system's file system they are anonymous `tempfile`s. On any other [`Vfs`]
//! (such as the browser's OPFS pool, which has no `std::fs`) they are ordinary files with unique
//! names, removed when dropped.

use std::fmt;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::storage::vfs::{DbFile, OpenMode, Vfs};

/// Where a sort creates its temporary files.
#[derive(Debug, Clone)]
pub(super) enum SpillDir {
    #[cfg(feature = "bulk-import")]
    Os(PathBuf),
    Vfs {
        vfs: Vfs,
        dir: PathBuf,
    },
}

impl SpillDir {
    pub(super) fn create(&self) -> io::Result<SpillFile> {
        match self {
            #[cfg(feature = "bulk-import")]
            SpillDir::Os(dir) => Ok(SpillFile::Os(tempfile::tempfile_in(dir)?)),
            SpillDir::Vfs { vfs, dir } => {
                static NEXT: AtomicU64 = AtomicU64::new(0);
                let n = NEXT.fetch_add(1, Ordering::Relaxed);
                let path = dir.join(format!(".sort-{n}.tmp"));
                vfs.create_dir_all(dir)?;
                let file = vfs.open(&path, OpenMode::CreateTruncate)?;
                Ok(SpillFile::Vfs(VfsSpillFile {
                    file,
                    pos: 0,
                    vfs: vfs.clone(),
                    path,
                }))
            }
        }
    }
}

/// One temporary file, deleted when dropped.
pub(super) enum SpillFile {
    #[cfg(feature = "bulk-import")]
    Os(std::fs::File),
    Vfs(VfsSpillFile),
}

pub(super) struct VfsSpillFile {
    file: DbFile,
    pos: u64,
    vfs: Vfs,
    path: PathBuf,
}

impl Drop for VfsSpillFile {
    fn drop(&mut self) {
        let _ = self.vfs.remove_file(&self.path);
    }
}

impl fmt::Debug for SpillFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SpillFile")
    }
}

impl SpillFile {
    pub(super) fn set_len(&mut self, len: u64) -> io::Result<()> {
        match self {
            #[cfg(feature = "bulk-import")]
            SpillFile::Os(f) => f.set_len(len),
            SpillFile::Vfs(f) => f.file.set_len(len),
        }
    }
}

impl Read for SpillFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(feature = "bulk-import")]
            SpillFile::Os(f) => f.read(buf),
            SpillFile::Vfs(f) => {
                let left = f.file.len()?.saturating_sub(f.pos);
                let n = usize::try_from(left).unwrap_or(usize::MAX).min(buf.len());
                f.file.read_exact_at(&mut buf[..n], f.pos)?;
                f.pos += n as u64;
                Ok(n)
            }
        }
    }
}

impl Write for SpillFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(feature = "bulk-import")]
            SpillFile::Os(f) => f.write(buf),
            SpillFile::Vfs(f) => {
                f.file.write_all_at(buf, f.pos)?;
                f.pos += buf.len() as u64;
                Ok(buf.len())
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(feature = "bulk-import")]
            SpillFile::Os(f) => f.flush(),
            SpillFile::Vfs(_) => Ok(()), // written straight through; it need not outlive a crash
        }
    }
}

impl Seek for SpillFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            #[cfg(feature = "bulk-import")]
            SpillFile::Os(f) => f.seek(to),
            SpillFile::Vfs(f) => {
                let pos = match to {
                    SeekFrom::Start(n) => Some(n),
                    SeekFrom::End(d) => f.file.len()?.checked_add_signed(d),
                    SeekFrom::Current(d) => f.pos.checked_add_signed(d),
                };
                f.pos = pos.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "seek before the start of the file",
                    )
                })?;
                Ok(f.pos)
            }
        }
    }
}
