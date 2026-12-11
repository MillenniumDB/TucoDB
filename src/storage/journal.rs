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
    file: File,
    original_page_count: u32,
    nonce: u64,
    logged_pages: HashSet<u32>,
    unsynced_records: usize,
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

        file.write_all(&header)?;
        file.sync_data()?;

        Ok(Self {
            journal_path,
            file,
            original_page_count,
            nonce,
            logged_pages: HashSet::new(),
            unsynced_records: 0,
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

        let write_res = self
            .file
            .write_all(&rec_header)
            .and_then(|_| self.file.write_all(original_bytes));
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
    pub fn sync(&mut self) -> Result<()> {
        self.check_error()?;
        if self.unsynced_records > 0 {
            if let Err(e) = self.file.sync_data() {
                self.sticky_error = Some(format!("Rollback journal sync failed: {}", e));
                return Err(DatabaseError::Io(e));
            }
            self.unsynced_records = 0;
        }
        Ok(())
    }

    /// Closes and deletes the journal file (the atomic commit point after `.db` has been synced).
    pub fn commit_and_remove(self) -> Result<()> {
        let path = self.journal_path;
        drop(self.file);
        if path.exists() {
            fs::remove_file(&path)?;
        }
        Ok(())
    }

    /// Syncs any buffered journal writes, closes the journal handle, replays all before-images
    /// into `db_file`, truncates `db_file` back to `original_page_count`, and removes the journal.
    pub fn rollback_into(mut self, db_file: &File) -> Result<u32> {
        let _ = self.file.flush();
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

    fs::remove_file(journal_path)?;
    Ok(Some(original_page_count))
}
