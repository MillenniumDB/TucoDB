use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{DatabaseError, Result};
use crate::storage::file::PositionedIo;
use crate::storage::page::PAGE_SIZE;

const JOURNAL_MAGIC: [u8; 8] = *b"RDBJRNL1";
const JOURNAL_HEADER_SIZE: usize = 32;
const JOURNAL_RECORD_HEADER_SIZE: usize = 12;
const JOURNAL_RECORD_SIZE: usize = JOURNAL_RECORD_HEADER_SIZE + PAGE_SIZE;

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Returns the sidecar rollback journal path for a given `.db` file path (`<path>-journal`).
pub fn journal_path_for(db_path: &Path) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push("-journal");
    PathBuf::from(os)
}

#[inline]
/// Makes the creation or removal of `path` durable by syncing its directory (Unix). Windows
/// has no directory handles to sync; NTFS journals its metadata itself.
fn sync_parent_dir(path: &Path) -> io::Result<()> {
    #[cfg(test)]
    tests::DIR_SYNCS.with(|n| n.set(n.get() + 1));
    #[cfg(unix)]
    {
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn fnv1a64(parts: &[&[u8]]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for part in parts {
        for &b in *part {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x100000001b3u64);
        }
    }
    hash
}

fn next_nonce() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    nanos ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// Active page-level rollback journal for an in-progress write transaction.
///
/// Captures the original 4 KB before-image of each existing page modified during the
/// transaction so that explicit rollback or crash recovery restores the `.db` file
/// atomically to its pre-transaction state.
pub struct ActiveJournal {
    journal_path: PathBuf,
    /// Open until the commit point, which closes it before deleting the journal.
    file: Option<File>,
    original_page_count: u32,
    nonce: u64,
    /// The header as written, to restore it if invalidating it at commit fails.
    header: [u8; JOURNAL_HEADER_SIZE],
    logged_pages: HashSet<u32>,
    unsynced_records: usize,
    /// Whether the header and the journal's directory entry have been synced. Done by the
    /// first `sync`, which precedes every write to the `.db` file (undo-before-write).
    durable: bool,
    sticky_error: Option<String>,
}

impl ActiveJournal {
    /// Creates and syncs a fresh rollback journal header for a new write transaction.
    pub fn create(db_path: &Path, original_page_count: u32) -> Result<Self> {
        let journal_path = journal_path_for(db_path);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&journal_path)?;

        let nonce = next_nonce();
        let mut header = [0u8; JOURNAL_HEADER_SIZE];
        header[0..8].copy_from_slice(&JOURNAL_MAGIC);
        header[8..12].copy_from_slice(&original_page_count.to_le_bytes());
        header[12..16].copy_from_slice(&(PAGE_SIZE as u32).to_le_bytes());
        header[16..24].copy_from_slice(&nonce.to_le_bytes());
        let checksum = fnv1a64(&[&header[0..24]]);
        header[24..32].copy_from_slice(&checksum.to_le_bytes());

        // Synced by the first `sync`, before any `.db` write: until then a crash leaves the
        // `.db` file untouched, and recovery discards a journal with an incomplete header.
        file.write_all(&header)?;

        Ok(Self {
            journal_path,
            file: Some(file),
            original_page_count,
            nonce,
            header,
            logged_pages: HashSet::new(),
            unsynced_records: 0,
            durable: false,
            sticky_error: None,
        })
    }

    pub fn original_page_count(&self) -> u32 {
        self.original_page_count
    }

    pub fn logged_pages(&self) -> &HashSet<u32> {
        &self.logged_pages
    }

    /// Returns any latched journal I/O error encountered while capturing before-images.
    pub fn check_error(&self) -> Result<()> {
        if let Some(msg) = &self.sticky_error {
            Err(DatabaseError::Io(io::Error::other(msg.clone())))
        } else {
            Ok(())
        }
    }

    /// Appends the original 4 KB before-image of `page_number` if it existed before this
    /// transaction and has not already been logged.
    pub fn record_page(&mut self, page_number: u32, original_bytes: &[u8; PAGE_SIZE]) -> Result<()> {
        if self.sticky_error.is_some() {
            return self.check_error();
        }
        if page_number >= self.original_page_count {
            return Ok(());
        }
        if !self.logged_pages.insert(page_number) {
            return Ok(());
        }

        let page_bytes_le = page_number.to_le_bytes();
        let nonce_le = self.nonce.to_le_bytes();
        let checksum = fnv1a64(&[&nonce_le, &page_bytes_le, original_bytes]);

        let mut rec_header = [0u8; JOURNAL_RECORD_HEADER_SIZE];
        rec_header[0..4].copy_from_slice(&page_bytes_le);
        rec_header[4..12].copy_from_slice(&checksum.to_le_bytes());

        let file = self.file_mut();
        let write_res = file
            .write_all(&rec_header)
            .and_then(|_| file.write_all(original_bytes));
        if let Err(e) = write_res {
            self.sticky_error = Some(format!("Rollback journal write failed: {}", e));
            return Err(DatabaseError::Io(e));
        }

        self.unsynced_records += 1;
        Ok(())
    }

    /// Returns `true` if before-image records were appended since the last sync.
    pub fn has_unsynced(&self) -> bool {
        self.unsynced_records > 0
    }

    /// Flushes and syncs all pending before-image records to disk.
    /// Must be called before any dirty page of this transaction is written to the main `.db` file.
    ///
    /// The first call also syncs the header and the journal's directory entry (S4): without
    /// the latter, a crash could lose the whole journal file after `.db` pages were written,
    /// leaving a torn transaction nothing can roll back.
    pub fn sync(&mut self) -> Result<()> {
        self.check_error()?;
        if self.unsynced_records > 0 || !self.durable {
            let res = self.file_mut().sync_data().and_then(|()| {
                if self.durable {
                    Ok(())
                } else {
                    sync_parent_dir(&self.journal_path)
                }
            });
            if let Err(e) = res {
                self.sticky_error = Some(format!("Rollback journal sync failed: {}", e));
                return Err(DatabaseError::Io(e));
            }
            self.unsynced_records = 0;
            self.durable = true;
        }
        Ok(())
    }

    /// The atomic commit point, once every page of the transaction is synced to `.db`. After
    /// it, recovery no longer replays the journal; on error it still does, so an error always
    /// means "not committed" and the caller must roll back (S10).
    ///
    /// 1. The header is overwritten with zeros (not yet synced), so a journal that survives a
    ///    crash from here on is either still valid (the commit was not acknowledged: rolling
    ///    back is correct) or invalid (the data is already synced: committed).
    /// 2. Normal path: the journal is deleted and the directory synced. That makes the commit
    ///    durable without a sync of the journal file itself.
    /// 3. If deleting or syncing the directory fails, syncing the zeroed header (through the
    ///    open handle, which works even once the file is deleted) is the commit point instead.
    ///    If that fails too, the original header is restored where possible and the error
    ///    returned.
    pub fn commit(&mut self) -> Result<()> {
        self.check_error()?;
        #[cfg(test)]
        if tests::FAIL_COMMIT.with(std::cell::Cell::get) {
            return Err(DatabaseError::Io(io::Error::other("injected commit failure")));
        }
        let zeros = [0u8; JOURNAL_HEADER_SIZE];
        if let Err(e) = self.file_mut().write_all_at(&zeros, 0) {
            self.restore_header();
            return Err(DatabaseError::Io(e));
        }
        // Close before deleting: deleting the journal while it was still open made every
        // commit about 25% slower (macOS, APFS).
        drop(self.file.take());

        #[cfg(test)]
        let skip_remove = tests::FAIL_REMOVE.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let skip_remove = false;
        if !skip_remove && fs::remove_file(&self.journal_path).is_ok() {
            // The journal is gone, so the commit stands. If this directory sync fails, a crash
            // could still bring the file back, and with a valid header only if the unsynced
            // zeroed header was lost as well. There is nothing left to roll back with, so the
            // transaction is reported as committed (its pages are synced in `.db`).
            let _ = sync_parent_dir(&self.journal_path);
            return Ok(());
        }

        // The delete failed, so the file is still there: its synced zeroed header is the
        // commit point.
        let synced = OpenOptions::new()
            .write(true)
            .open(&self.journal_path)
            .and_then(|f| f.sync_data());
        if let Err(e) = synced {
            self.restore_header();
            return Err(DatabaseError::Io(e));
        }
        Ok(())
    }

    fn file_mut(&mut self) -> &mut File {
        self.file
            .as_mut()
            .expect("the journal file is open until the commit")
    }

    /// Best-effort: writes the original header back and syncs it, so the journal is valid
    /// again for the rollback that follows a failed commit.
    fn restore_header(&mut self) {
        let _ = OpenOptions::new()
            .write(true)
            .open(&self.journal_path)
            .and_then(|f| {
                f.write_all_at(&self.header, 0)?;
                f.sync_data()
            });
    }

    /// Closes a journal after [`Self::commit`], deleting the file if the commit left it behind.
    /// Only cleanup: the commit is already durable, so failures are ignored (an invalidated
    /// journal left behind is discarded on open).
    pub fn remove_committed(self) {
        let path = self.journal_path;
        drop(self.file);
        #[cfg(test)]
        if tests::FAIL_REMOVE.with(std::cell::Cell::get) {
            return;
        }
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
    }

    /// Syncs any buffered journal writes, closes the journal handle, replays all before-images
    /// into `db_file`, truncates `db_file` back to `original_page_count`, and removes the journal.
    pub fn rollback_into(mut self, db_file: &File) -> Result<u32> {
        if let Some(file) = self.file.as_mut() {
            let _ = file.flush();
        }
        let path = self.journal_path;
        let orig = self.original_page_count;
        drop(self.file);

        let restored = recover_journal_file(&path, db_file)?;
        Ok(restored.unwrap_or(orig))
    }
}

/// Checks for a leftover `<db_path>-journal` file on open or rollback.
/// If a valid journal exists, restores all checksum-verified original 4 KB pages into `db_file`,
/// truncates `db_file` back to `original_page_count`, syncs `db_file`, and removes the journal.
///
/// Returns `Ok(Some(restored_page_count))` if recovery was performed, or `Ok(None)` if no valid
/// journal existed.
pub fn recover_journal_file(journal_path: &Path, db_file: &File) -> Result<Option<u32>> {
    if !journal_path.exists() {
        return Ok(None);
    }

    let mut raw = Vec::new();
    {
        let mut jf = File::open(journal_path)?;
        jf.read_to_end(&mut raw)?;
    }

    if raw.len() < JOURNAL_HEADER_SIZE {
        // Journal crashed before header was completely written; main DB was never modified.
        fs::remove_file(journal_path)?;
        return Ok(None);
    }

    if raw[0..8] != JOURNAL_MAGIC {
        fs::remove_file(journal_path)?;
        return Ok(None);
    }

    let expected_hdr_cksum = fnv1a64(&[&raw[0..24]]);
    let stored_hdr_cksum = u64::from_le_bytes(raw[24..32].try_into().unwrap());
    if expected_hdr_cksum != stored_hdr_cksum {
        fs::remove_file(journal_path)?;
        return Ok(None);
    }

    let original_page_count = u32::from_le_bytes(raw[8..12].try_into().unwrap());
    let page_size = u32::from_le_bytes(raw[12..16].try_into().unwrap()) as usize;
    let nonce = u64::from_le_bytes(raw[16..24].try_into().unwrap());
    if page_size != PAGE_SIZE {
        return Err(DatabaseError::CorruptedDatabase(
            journal_path.to_path_buf(),
            format!("Journal page size {} does not match {}", page_size, PAGE_SIZE),
        ));
    }

    let nonce_le = nonce.to_le_bytes();
    let mut pos = JOURNAL_HEADER_SIZE;
    while pos + JOURNAL_RECORD_SIZE <= raw.len() {
        let page_num_bytes = &raw[pos..pos + 4];
        let page_number = u32::from_le_bytes(page_num_bytes.try_into().unwrap());
        let stored_cksum = u64::from_le_bytes(raw[pos + 4..pos + 12].try_into().unwrap());
        let page_bytes = &raw[pos + 12..pos + JOURNAL_RECORD_SIZE];

        let expected_cksum = fnv1a64(&[&nonce_le, page_num_bytes, page_bytes]);
        if expected_cksum != stored_cksum {
            // Stop at torn/unflushed tail record; subsequent records cannot be valid.
            break;
        }

        if page_number < original_page_count {
            let offset = (page_number as u64) * (PAGE_SIZE as u64);
            db_file.write_all_at(page_bytes, offset)?;
        }

        pos += JOURNAL_RECORD_SIZE;
    }

    let target_len = (original_page_count as u64) * (PAGE_SIZE as u64);
    db_file.set_len(target_len)?;
    db_file.sync_all()?;

    // Durable removal: a stale journal reappearing after later unjournaled writes (such as
    // `Database::flush`) would replay old before-images over them.
    fs::remove_file(journal_path)?;
    sync_parent_dir(journal_path)?;
    Ok(Some(original_page_count))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        /// Directory syncs made by this thread (tests run on separate threads).
        pub(super) static DIR_SYNCS: Cell<u32> = const { Cell::new(0) };
        /// Makes `ActiveJournal::commit` fail on this thread (fault injection).
        pub(crate) static FAIL_COMMIT: Cell<bool> = const { Cell::new(false) };
        /// Makes `ActiveJournal::remove_committed` leave the file behind on this thread.
        pub(crate) static FAIL_REMOVE: Cell<bool> = const { Cell::new(false) };
    }

    fn dir_syncs() -> u32 {
        DIR_SYNCS.with(Cell::get)
    }

    /// S4: the journal's directory entry is synced before the first `.db` write (the first
    /// `sync`), and after the journal is deleted at commit; later syncs need no directory sync.
    #[test]
    fn journal_creation_and_removal_are_durable() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("graph.db");
        std::fs::write(&db_path, [0u8; PAGE_SIZE]).unwrap();

        let start = dir_syncs();
        let mut journal = ActiveJournal::create(&db_path, 1).unwrap();
        assert_eq!(dir_syncs(), start, "creation alone writes nothing to .db, so no sync yet");
        journal.record_page(0, &[1u8; PAGE_SIZE]).unwrap();
        journal.sync().unwrap();
        assert_eq!(dir_syncs(), start + 1, "the first sync must also sync the directory");
        journal.sync().unwrap();
        assert_eq!(dir_syncs(), start + 1);
        journal.commit().unwrap();
        assert_eq!(dir_syncs(), start + 2, "the journal deletion must be synced");
        journal.remove_committed();
        assert!(!journal_path_for(&db_path).exists());
    }

    /// A transaction that wrote nothing still syncs before its first `.db` write: `sync` with
    /// no records must make the header and directory entry durable (appended pages need the
    /// journal's original page count to be truncated on rollback).
    #[test]
    fn first_sync_without_records_makes_header_durable() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("graph.db");
        std::fs::write(&db_path, []).unwrap();
        let start = dir_syncs();
        let mut journal = ActiveJournal::create(&db_path, 0).unwrap();
        journal.sync().unwrap();
        assert_eq!(dir_syncs(), start + 1);
        let db = File::options().read(true).write(true).open(&db_path).unwrap();
        db.set_len(PAGE_SIZE as u64).unwrap();
        // Recovery from this journal truncates the appended page.
        drop(journal);
        assert_eq!(recover_journal_file(&journal_path_for(&db_path), &db).unwrap(), Some(0));
        assert_eq!(db.metadata().unwrap().len(), 0);
    }
}

#[cfg(test)]
mod commit_tests {
    use super::tests::{FAIL_COMMIT, FAIL_REMOVE};
    use super::*;

    /// S10: if the journal cannot be deleted, `commit` syncs its zeroed header instead, so
    /// recovery ignores the file left behind and the transaction stays committed.
    #[test]
    fn committed_journal_left_behind_is_ignored() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("graph.db");
        std::fs::write(&db_path, [7u8; PAGE_SIZE]).unwrap();
        let mut journal = ActiveJournal::create(&db_path, 1).unwrap();
        journal.record_page(0, &[1u8; PAGE_SIZE]).unwrap();
        journal.sync().unwrap();
        // The delete fails, so the synced zeroed header is the commit point.
        FAIL_REMOVE.with(|f| f.set(true));
        journal.commit().unwrap();
        journal.remove_committed();
        FAIL_REMOVE.with(|f| f.set(false));
        let jpath = journal_path_for(&db_path);
        assert!(jpath.exists());
        let db = File::options().read(true).write(true).open(&db_path).unwrap();
        assert_eq!(recover_journal_file(&jpath, &db).unwrap(), None);
        assert!(!jpath.exists());
        assert_eq!(std::fs::read(&db_path).unwrap()[0], 7, "the commit was rolled back");
    }

    /// S10: if `commit` fails, the journal is still valid, so rolling back restores the page.
    #[test]
    fn failed_commit_keeps_journal_valid() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("graph.db");
        std::fs::write(&db_path, [7u8; PAGE_SIZE]).unwrap();
        let mut journal = ActiveJournal::create(&db_path, 1).unwrap();
        journal.record_page(0, &[1u8; PAGE_SIZE]).unwrap();
        journal.sync().unwrap();
        FAIL_COMMIT.with(|f| f.set(true));
        assert!(journal.commit().is_err());
        FAIL_COMMIT.with(|f| f.set(false));
        let db = File::options().read(true).write(true).open(&db_path).unwrap();
        assert_eq!(journal.rollback_into(&db).unwrap(), 1);
        assert_eq!(std::fs::read(&db_path).unwrap()[0], 1);
    }
}
