use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{DatabaseError, Result};
use crate::storage::page::PAGE_SIZE;
use crate::storage::vfs::{DbFile, OpenMode, Vfs};

/// Version 2 adds sidecar records. Recovery also accepts version 1 journals (page records
/// only), so a hot journal left by an older build is still rolled back after an upgrade.
const JOURNAL_MAGIC: [u8; 8] = *b"RDBJRNL2";
const JOURNAL_MAGIC_V1: [u8; 8] = *b"RDBJRNL1";
const JOURNAL_HEADER_SIZE: usize = 32;
const JOURNAL_RECORD_HEADER_SIZE: usize = 12;
const JOURNAL_RECORD_SIZE: usize = JOURNAL_RECORD_HEADER_SIZE + PAGE_SIZE;

/// Page number that marks a sidecar record instead of a page record. Layout after it:
/// `checksum: u64`, `body_len: u32`, then the body: `kind: u8`, `name_len: u16`, the sidecar's
/// file name (relative to the journal's directory), `value: u64`, then for
/// [`SidecarUndo::Bytes`] the before-image bytes. The checksum covers the nonce, `body_len` and
/// the body.
const SIDECAR_MARKER: u32 = u32::MAX;
const SIDECAR_BYTES: u8 = 1;
const SIDECAR_LENGTH: u8 = 2;
/// Upper bound on a sidecar record's body; recovery treats a longer one as torn.
const MAX_SIDECAR_BODY: usize = 64 * 1024;

/// Undo information for a sidecar file next to the `.db` file (the tensor `.vec` and `.meta`
/// files), logged in the rollback journal so that recovery restores sidecars together with
/// the pages: one commit point for both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarUndo {
    /// The bytes at `offset` before the transaction overwrote them.
    Bytes { file: String, offset: u64, bytes: Vec<u8> },
    /// The file's length before the transaction; recovery truncates it back (and removes the
    /// file if it did not exist, length 0).
    Length { file: String, len: u64 },
}

impl SidecarUndo {
    fn encode(&self) -> Vec<u8> {
        let (kind, file, value, payload): (u8, &str, u64, &[u8]) = match self {
            SidecarUndo::Bytes { file, offset, bytes } => (SIDECAR_BYTES, file, *offset, bytes),
            SidecarUndo::Length { file, len } => (SIDECAR_LENGTH, file, *len, &[]),
        };
        let mut body = Vec::with_capacity(1 + 2 + file.len() + 8 + payload.len());
        body.push(kind);
        body.extend_from_slice(&(file.len() as u16).to_le_bytes());
        body.extend_from_slice(file.as_bytes());
        body.extend_from_slice(&value.to_le_bytes());
        body.extend_from_slice(payload);
        body
    }

    fn decode(body: &[u8]) -> Option<Self> {
        let kind = *body.first()?;
        let name_len = u16::from_le_bytes(body.get(1..3)?.try_into().ok()?) as usize;
        let file = std::str::from_utf8(body.get(3..3 + name_len)?).ok()?.to_string();
        // A name is a plain file name: never a path that could leave the directory.
        if file.is_empty() || file.contains(['/', '\\']) || file == "." || file == ".." {
            return None;
        }
        let rest = body.get(3 + name_len..)?;
        let value = u64::from_le_bytes(rest.get(0..8)?.try_into().ok()?);
        match kind {
            SIDECAR_BYTES => Some(SidecarUndo::Bytes { file, offset: value, bytes: rest[8..].to_vec() }),
            SIDECAR_LENGTH if rest.len() == 8 => Some(SidecarUndo::Length { file, len: value }),
            _ => None,
        }
    }
}

/// Size of the commit record that may follow the last page of `.db` (see [`CommitOutcome`]).
pub const COMMIT_RECORD_SIZE: usize = 32;
const COMMIT_RECORD_MAGIC: [u8; 8] = *b"RDBCMIT1";

/// How a journal commit ended. The commit stands in both cases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitOutcome {
    /// The journal's deletion is durable.
    Settled,
    /// The journal was deleted but syncing its directory failed, so a power loss could bring
    /// it back (S10). The caller writes a commit record with `nonce` after the last page of
    /// `.db` and syncs it ([`write_commit_record`]): recovery then knows the journal is
    /// committed and discards it. The record is removed by [`settle_commit_record`] once the
    /// directory sync succeeds.
    Unsettled { nonce: u64 },
}

fn encode_commit_record(nonce: u64) -> [u8; COMMIT_RECORD_SIZE] {
    let mut rec = [0u8; COMMIT_RECORD_SIZE];
    rec[0..8].copy_from_slice(&COMMIT_RECORD_MAGIC);
    rec[8..16].copy_from_slice(&nonce.to_le_bytes());
    let checksum = fnv1a64(&[&rec[0..24]]);
    rec[24..32].copy_from_slice(&checksum.to_le_bytes());
    rec
}

/// Writes the commit record of the transaction `nonce` after `.db`'s last committed page
/// (`page_count`) and syncs `.db`. See [`CommitOutcome::Unsettled`].
pub fn write_commit_record(db_file: &DbFile, page_count: u32, nonce: u64) -> Result<()> {
    let offset = (page_count as u64) * (PAGE_SIZE as u64);
    db_file.set_len(offset)?;
    db_file.write_all_at(&encode_commit_record(nonce), offset)?;
    db_file.sync_all()?;
    Ok(())
}

/// The nonce in `.db`'s commit record, if the file ends with a valid one.
pub fn read_commit_record(db_file: &DbFile) -> Result<Option<u64>> {
    let len = db_file.len()?;
    if len % (PAGE_SIZE as u64) != COMMIT_RECORD_SIZE as u64 {
        return Ok(None);
    }
    let mut rec = [0u8; COMMIT_RECORD_SIZE];
    db_file.read_exact_at(&mut rec, len - COMMIT_RECORD_SIZE as u64)?;
    let valid = rec[0..8] == COMMIT_RECORD_MAGIC
        && fnv1a64(&[&rec[0..24]]).to_le_bytes() == rec[24..32];
    Ok(valid.then(|| u64::from_le_bytes(rec[8..16].try_into().unwrap())))
}

/// Removes `.db`'s commit record once the journal's deletion is known to be durable: syncs
/// the journal's directory first, and fails (keeping the record) if that fails. Returns
/// whether there was a record. The truncation needs no sync: a record that reappears after
/// a crash matches no journal and is removed at the next open.
pub fn settle_commit_record(vfs: &Vfs, journal_path: &Path, db_file: &DbFile) -> Result<bool> {
    if read_commit_record(db_file)?.is_none() {
        return Ok(false);
    }
    sync_parent_dir(vfs, journal_path)?;
    let len = db_file.len()?;
    db_file.set_len(len - len % (PAGE_SIZE as u64))?;
    Ok(true)
}

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Returns the sidecar rollback journal path for a given `.db` file path (`<path>-journal`).
pub fn journal_path_for(db_path: &Path) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push("-journal");
    PathBuf::from(os)
}

/// Makes the creation or removal of `path` durable by syncing its directory
/// ([`Vfs::sync_parent_dir`]).
fn sync_parent_dir(vfs: &Vfs, path: &Path) -> io::Result<()> {
    #[cfg(test)]
    tests::DIR_SYNCS.with(|n| n.set(n.get() + 1));
    vfs.sync_parent_dir(path)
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
    /// Open until the commit point, which closes it before deleting the journal.
    file: Option<DbFile>,
    vfs: Vfs,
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
    pub fn create(vfs: &Vfs, db_path: &Path, original_page_count: u32) -> Result<Self> {
        let journal_path = journal_path_for(db_path);
        let file = vfs.open(&journal_path, OpenMode::CreateTruncate)?;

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
            vfs: vfs.clone(),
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

    /// Appends sidecar undo information (see [`SidecarUndo`]). Like page before-images, it is
    /// durable after the next [`Self::sync`], which must precede the sidecar write it undoes.
    pub fn record_sidecar(&mut self, undo: &SidecarUndo) -> Result<()> {
        self.check_error()?;
        let body = undo.encode();
        if body.len() > MAX_SIDECAR_BODY {
            return Err(DatabaseError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sidecar undo record too large",
            )));
        }
        let body_len = (body.len() as u32).to_le_bytes();
        let checksum = fnv1a64(&[&self.nonce.to_le_bytes(), &body_len, &body]);
        let mut rec = Vec::with_capacity(16 + body.len());
        rec.extend_from_slice(&SIDECAR_MARKER.to_le_bytes());
        rec.extend_from_slice(&checksum.to_le_bytes());
        rec.extend_from_slice(&body_len);
        rec.extend_from_slice(&body);
        if let Err(e) = self.file_mut().write_all(&rec) {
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
                    sync_parent_dir(&self.vfs, &self.journal_path)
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
    pub fn commit(&mut self) -> Result<CommitOutcome> {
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
        if !skip_remove && self.vfs.remove_file(&self.journal_path).is_ok() {
            // The journal is gone, so the commit stands. If this directory sync fails, a crash
            // could still bring the file back, with a valid header if the unsynced zeroed
            // header was lost as well: the caller must record the commit in `.db` (S10).
            #[cfg(test)]
            let dir_synced = !tests::FAIL_DIR_SYNC.with(std::cell::Cell::get)
                && sync_parent_dir(&self.vfs, &self.journal_path).is_ok();
            #[cfg(not(test))]
            let dir_synced = sync_parent_dir(&self.vfs, &self.journal_path).is_ok();
            return Ok(if dir_synced {
                CommitOutcome::Settled
            } else {
                CommitOutcome::Unsettled { nonce: self.nonce }
            });
        }

        // The delete failed, so the file is still there: its synced zeroed header is the
        // commit point.
        let synced = self
            .vfs
            .open(&self.journal_path, OpenMode::ReadWrite)
            .and_then(|f| f.sync_data());
        if let Err(e) = synced {
            self.restore_header();
            return Err(DatabaseError::Io(e));
        }
        Ok(CommitOutcome::Settled)
    }

    fn file_mut(&mut self) -> &mut DbFile {
        self.file
            .as_mut()
            .expect("the journal file is open until the commit")
    }

    /// Best-effort: writes the original header back and syncs it, so the journal is valid
    /// again for the rollback that follows a failed commit.
    fn restore_header(&mut self) {
        let _ = self
            .vfs
            .open(&self.journal_path, OpenMode::ReadWrite)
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
        if self.vfs.exists(&path) {
            let _ = self.vfs.remove_file(&path);
        }
    }

    /// Syncs any buffered journal writes, closes the journal handle, replays all before-images
    /// into `db_file`, truncates `db_file` back to `original_page_count`, and removes the journal.
    pub fn rollback_into(self, db_file: &DbFile) -> Result<u32> {
        let path = self.journal_path;
        let orig = self.original_page_count;
        drop(self.file);

        let restored = recover_journal_file(&self.vfs, &path, db_file)?;
        Ok(restored.unwrap_or(orig))
    }
}

/// Checks for a leftover `<db_path>-journal` file on open or rollback.
/// If a valid journal exists, restores all checksum-verified original 4 KB pages into `db_file`,
/// truncates `db_file` back to `original_page_count`, syncs `db_file`, and removes the journal.
///
/// Returns `Ok(Some(restored_page_count))` if recovery was performed, or `Ok(None)` if no valid
/// journal existed.
pub fn recover_journal_file(
    vfs: &Vfs,
    journal_path: &Path,
    db_file: &DbFile,
) -> Result<Option<u32>> {
    if !vfs.exists(journal_path) {
        return Ok(None);
    }

    // Streamed, never read whole (S8): a large transaction's journal can be larger than memory.
    let mut reader = JournalReader::new(vfs.open(journal_path, OpenMode::Read)?)?;

    let Some(header) = reader.get(0, JOURNAL_HEADER_SIZE)? else {
        // Journal crashed before header was completely written; main DB was never modified.
        vfs.remove_file(journal_path)?;
        return Ok(None);
    };
    let header: [u8; JOURNAL_HEADER_SIZE] = header.try_into().unwrap();

    if header[0..8] != JOURNAL_MAGIC && header[0..8] != JOURNAL_MAGIC_V1 {
        vfs.remove_file(journal_path)?;
        return Ok(None);
    }

    let expected_hdr_cksum = fnv1a64(&[&header[0..24]]);
    let stored_hdr_cksum = u64::from_le_bytes(header[24..32].try_into().unwrap());
    if expected_hdr_cksum != stored_hdr_cksum {
        vfs.remove_file(journal_path)?;
        return Ok(None);
    }

    let original_page_count = u32::from_le_bytes(header[8..12].try_into().unwrap());
    let page_size = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
    let nonce = u64::from_le_bytes(header[16..24].try_into().unwrap());
    if page_size != PAGE_SIZE {
        return Err(DatabaseError::CorruptedDatabase(
            journal_path.to_path_buf(),
            format!("Journal page size {} does not match {}", page_size, PAGE_SIZE),
        ));
    }

    // The journal of a committed transaction, back after a crash because its deletion was
    // never made durable (S10): `.db` holds the commit, so the journal must not undo it.
    if read_commit_record(db_file)? == Some(nonce) {
        drop(reader);
        vfs.remove_file(journal_path)?;
        sync_parent_dir(vfs, journal_path)?;
        let len = db_file.len()?;
        db_file.set_len(len - len % (PAGE_SIZE as u64))?;
        return Ok(None);
    }

    let nonce_le = nonce.to_le_bytes();
    let mut pos = JOURNAL_HEADER_SIZE as u64;
    let mut sidecars = SidecarRestorer::new(vfs, journal_path);
    while let Some(rec_header) = reader.get(pos, JOURNAL_RECORD_HEADER_SIZE)? {
        let page_number = u32::from_le_bytes(rec_header[0..4].try_into().unwrap());
        let stored_cksum = u64::from_le_bytes(rec_header[4..12].try_into().unwrap());
        if page_number == SIDECAR_MARKER {
            let Some(len_bytes) = reader.get(pos + 12, 4)? else { break };
            let len_bytes: [u8; 4] = len_bytes.try_into().unwrap();
            let body_len = u32::from_le_bytes(len_bytes) as usize;
            if body_len > MAX_SIDECAR_BODY {
                break; // Torn: no valid record is this long.
            }
            let Some(body) = reader.get(pos + 16, body_len)? else { break };
            if fnv1a64(&[&nonce_le, &len_bytes, body]) != stored_cksum {
                break;
            }
            match SidecarUndo::decode(body) {
                Some(undo) => sidecars.apply(&undo)?,
                None => break,
            }
            pos += 16 + body_len as u64;
            continue;
        }
        let Some(record) = reader.get(pos, JOURNAL_RECORD_SIZE)? else { break };
        let page_bytes = &record[12..JOURNAL_RECORD_SIZE];

        let expected_cksum = fnv1a64(&[&nonce_le, &record[0..4], page_bytes]);
        if expected_cksum != stored_cksum {
            // Stop at torn/unflushed tail record; subsequent records cannot be valid.
            break;
        }

        if page_number < original_page_count {
            let offset = (page_number as u64) * (PAGE_SIZE as u64);
            db_file.write_all_at(page_bytes, offset)?;
        }

        pos += JOURNAL_RECORD_SIZE as u64;
    }
    drop(reader);

    let target_len = (original_page_count as u64) * (PAGE_SIZE as u64);
    db_file.set_len(target_len)?;
    db_file.sync_all()?;
    sidecars.finish()?;

    // Durable removal: a stale journal reappearing after later unjournaled writes (such as
    // `Database::flush`) would replay old before-images over them.
    vfs.remove_file(journal_path)?;
    sync_parent_dir(vfs, journal_path)?;
    Ok(Some(original_page_count))
}

/// Bytes read from the journal per read call during recovery.
const JOURNAL_READ_CHUNK: usize = 64 * JOURNAL_RECORD_SIZE;

/// Reads a journal in bounded windows, so recovery's memory does not grow with its size.
struct JournalReader {
    file: DbFile,
    len: u64,
    buf: Vec<u8>,
    buf_start: u64,
}

impl JournalReader {
    fn new(file: DbFile) -> Result<Self> {
        let len = file.len()?;
        Ok(Self { file, len, buf: Vec::new(), buf_start: 0 })
    }

    /// The `n` bytes at `pos`, or `None` if the journal ends before them.
    fn get(&mut self, pos: u64, n: usize) -> Result<Option<&[u8]>> {
        let Some(end) = pos.checked_add(n as u64) else { return Ok(None) };
        if end > self.len {
            return Ok(None);
        }
        let buf_end = self.buf_start + self.buf.len() as u64;
        if pos < self.buf_start || end > buf_end {
            let want = (self.len - pos).min(n.max(JOURNAL_READ_CHUNK) as u64) as usize;
            self.buf.resize(want, 0);
            #[cfg(test)]
            tests::MAX_READ.with(|m| m.set(m.get().max(want)));
            self.file.read_exact_at(&mut self.buf, pos)?;
            self.buf_start = pos;
        }
        let at = (pos - self.buf_start) as usize;
        Ok(Some(&self.buf[at..at + n]))
    }
}

/// Applies sidecar undo records, in journal order, to the files next to the journal as
/// recovery reads them; [`Self::finish`] then truncates each file to its logged length
/// (removing it if it did not exist, length 0) and syncs it. Idempotent, so a crash during
/// recovery is repaired by the next recovery: the journal is deleted only after `finish`.
struct SidecarRestorer<'a> {
    vfs: &'a Vfs,
    journal_path: &'a Path,
    dir: &'a Path,
    /// Open handles of files written so far, by name.
    open: Vec<(String, DbFile)>,
    /// The first length logged for each file: its length before the transaction.
    lengths: Vec<(String, u64)>,
}

impl<'a> SidecarRestorer<'a> {
    fn new(vfs: &'a Vfs, journal_path: &'a Path) -> Self {
        let dir = journal_path.parent().unwrap_or(Path::new(""));
        Self { vfs, journal_path, dir, open: Vec::new(), lengths: Vec::new() }
    }

    fn handle(&mut self, file: &str) -> Result<Option<&DbFile>> {
        if let Some(i) = self.open.iter().position(|(f, _)| f == file) {
            return Ok(Some(&self.open[i].1));
        }
        let path = self.dir.join(file);
        if !self.vfs.exists(&path) {
            return Ok(None);
        }
        let handle = self.vfs.open(&path, OpenMode::ReadWrite)?;
        self.open.push((file.to_string(), handle));
        Ok(self.open.last().map(|(_, h)| h))
    }

    fn apply(&mut self, undo: &SidecarUndo) -> Result<()> {
        match undo {
            SidecarUndo::Bytes { file, offset, bytes } => {
                if let Some(h) = self.handle(file)? {
                    h.write_all_at(bytes, *offset)?;
                }
            }
            SidecarUndo::Length { file, len } => {
                if !self.lengths.iter().any(|(f, _)| f == file) {
                    self.lengths.push((file.clone(), *len));
                }
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        let mut removed = false;
        for (file, len) in std::mem::take(&mut self.lengths) {
            let path = self.dir.join(&file);
            if !self.vfs.exists(&path) {
                continue;
            }
            if len == 0 {
                self.open.retain(|(f, _)| *f != file);
                self.vfs.remove_file(&path)?;
                removed = true;
            } else if let Some(h) = self.handle(&file)?
                && h.len()? != len
            {
                h.set_len(len)?;
            }
        }
        for (_, h) in &self.open {
            h.sync_all()?;
        }
        if removed {
            sync_parent_dir(self.vfs, self.journal_path)?;
        }
        Ok(())
    }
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

    thread_local! {
        /// Makes the directory sync after the journal's deletion fail.
        pub(crate) static FAIL_DIR_SYNC: Cell<bool> = const { Cell::new(false) };
        pub(crate) static MAX_READ: Cell<usize> = const { Cell::new(0) };
    }

    fn dir_syncs() -> u32 {
        DIR_SYNCS.with(Cell::get)
    }

    /// Sidecar undo records restore bytes, truncate a grown file, and remove a file that did
    /// not exist before the transaction; a torn record at the tail stops replay cleanly.
    #[test]
    fn recovery_restores_sidecars() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("graph.db");
        std::fs::write(&db_path, [0u8; PAGE_SIZE]).unwrap();
        let side = dir.path().join("t.meta");
        let new = dir.path().join("n.meta");
        std::fs::write(&side, [1u8; 32]).unwrap();

        let mut journal = ActiveJournal::create(&Vfs::Os, &db_path, 1).unwrap();
        for undo in [
            SidecarUndo::Length { file: "t.meta".into(), len: 32 },
            SidecarUndo::Bytes { file: "t.meta".into(), offset: 16, bytes: vec![1u8; 16] },
            SidecarUndo::Length { file: "n.meta".into(), len: 0 },
        ] {
            journal.record_sidecar(&undo).unwrap();
        }
        journal.sync().unwrap();
        // The transaction overwrites a committed record, grows the file, creates another.
        let mut grown = vec![1u8; 16];
        grown.extend([9u8; 32]);
        std::fs::write(&side, &grown).unwrap();
        std::fs::write(&new, [5u8; 16]).unwrap();
        // A torn trailing record must be ignored.
        let jpath = journal_path_for(&db_path);
        drop(journal);
        let mut raw = std::fs::read(&jpath).unwrap();
        raw.extend_from_slice(&SIDECAR_MARKER.to_le_bytes());
        raw.extend_from_slice(&[0xAB; 12]);
        std::fs::write(&jpath, raw).unwrap();

        let db = Vfs::Os.open(&db_path, OpenMode::ReadWrite).unwrap();
        assert_eq!(recover_journal_file(&Vfs::Os, &jpath, &db).unwrap(), Some(1));
        assert_eq!(std::fs::read(&side).unwrap(), vec![1u8; 32]);
        assert!(!new.exists(), "a sidecar created by the transaction is removed");
        assert!(!jpath.exists());
    }

    /// S8: a journal many read windows long is recovered with bounded reads, including
    /// sidecar records that straddle a window boundary, up to a torn tail.
    #[test]
    fn large_journal_is_streamed() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("graph.db");
        let pages = 1000u32;
        std::fs::write(&db_path, vec![0xEEu8; pages as usize * PAGE_SIZE]).unwrap();
        let side = dir.path().join("t.meta");
        std::fs::write(&side, vec![0xEEu8; 16 * pages as usize]).unwrap();

        let mut journal = ActiveJournal::create(&Vfs::Os, &db_path, pages).unwrap();
        for p in 0..pages {
            journal.record_page(p, &[(p % 251) as u8; PAGE_SIZE]).unwrap();
            // Variable-length records shift page records off window boundaries.
            journal
                .record_sidecar(&SidecarUndo::Bytes {
                    file: "t.meta".into(),
                    offset: 16 * p as u64,
                    bytes: vec![(p % 7) as u8; 16],
                })
                .unwrap();
        }
        journal.sync().unwrap();
        let jpath = journal_path_for(&db_path);
        drop(journal);
        let mut raw = std::fs::read(&jpath).unwrap();
        let journal_len = raw.len();
        raw.extend_from_slice(&[0x55; 3000]); // torn tail
        std::fs::write(&jpath, raw).unwrap();

        MAX_READ.with(|m| m.set(0));
        let db = Vfs::Os.open(&db_path, OpenMode::ReadWrite).unwrap();
        assert_eq!(recover_journal_file(&Vfs::Os, &jpath, &db).unwrap(), Some(pages));
        let max_read = MAX_READ.with(Cell::get);
        assert!(max_read <= JOURNAL_READ_CHUNK && max_read * 10 < journal_len, "read {max_read} of {journal_len}");

        let db_bytes = std::fs::read(&db_path).unwrap();
        let side_bytes = std::fs::read(&side).unwrap();
        for p in 0..pages as usize {
            assert!(db_bytes[p * PAGE_SIZE..(p + 1) * PAGE_SIZE].iter().all(|&b| b == (p % 251) as u8), "page {p}");
            assert!(side_bytes[16 * p..16 * (p + 1)].iter().all(|&b| b == (p % 7) as u8), "record {p}");
        }
    }

    /// A hot journal written by an older build (version 1 magic) is still rolled back.
    #[test]
    fn version_1_journal_is_recovered() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("graph.db");
        std::fs::write(&db_path, [7u8; PAGE_SIZE]).unwrap();
        let mut journal = ActiveJournal::create(&Vfs::Os, &db_path, 1).unwrap();
        journal.record_page(0, &[3u8; PAGE_SIZE]).unwrap();
        journal.sync().unwrap();
        drop(journal);
        let jpath = journal_path_for(&db_path);
        let mut raw = std::fs::read(&jpath).unwrap();
        raw[0..8].copy_from_slice(&JOURNAL_MAGIC_V1);
        let checksum = fnv1a64(&[&raw[0..24]]);
        raw[24..32].copy_from_slice(&checksum.to_le_bytes());
        std::fs::write(&jpath, raw).unwrap();

        let db = Vfs::Os.open(&db_path, OpenMode::ReadWrite).unwrap();
        assert_eq!(recover_journal_file(&Vfs::Os, &jpath, &db).unwrap(), Some(1));
        assert_eq!(std::fs::read(&db_path).unwrap()[0], 3);
    }

    /// S4: the journal's directory entry is synced before the first `.db` write (the first
    /// `sync`), and after the journal is deleted at commit; later syncs need no directory sync.
    #[test]
    fn journal_creation_and_removal_are_durable() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("graph.db");
        std::fs::write(&db_path, [0u8; PAGE_SIZE]).unwrap();

        let start = dir_syncs();
        let mut journal = ActiveJournal::create(&Vfs::Os, &db_path, 1).unwrap();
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
        let mut journal = ActiveJournal::create(&Vfs::Os, &db_path, 0).unwrap();
        journal.sync().unwrap();
        assert_eq!(dir_syncs(), start + 1);
        let db = Vfs::Os.open(&db_path, OpenMode::ReadWrite).unwrap();
        db.set_len(PAGE_SIZE as u64).unwrap();
        // Recovery from this journal truncates the appended page.
        drop(journal);
        assert_eq!(recover_journal_file(&Vfs::Os, &journal_path_for(&db_path), &db).unwrap(), Some(0));
        assert_eq!(db.len().unwrap(), 0);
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
        let mut journal = ActiveJournal::create(&Vfs::Os, &db_path, 1).unwrap();
        journal.record_page(0, &[1u8; PAGE_SIZE]).unwrap();
        journal.sync().unwrap();
        // The delete fails, so the synced zeroed header is the commit point.
        FAIL_REMOVE.with(|f| f.set(true));
        journal.commit().unwrap();
        journal.remove_committed();
        FAIL_REMOVE.with(|f| f.set(false));
        let jpath = journal_path_for(&db_path);
        assert!(jpath.exists());
        let db = Vfs::Os.open(&db_path, OpenMode::ReadWrite).unwrap();
        assert_eq!(recover_journal_file(&Vfs::Os, &jpath, &db).unwrap(), None);
        assert!(!jpath.exists());
        assert_eq!(std::fs::read(&db_path).unwrap()[0], 7, "the commit was rolled back");
    }

    /// S10: if `commit` fails, the journal is still valid, so rolling back restores the page.
    #[test]
    fn failed_commit_keeps_journal_valid() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("graph.db");
        std::fs::write(&db_path, [7u8; PAGE_SIZE]).unwrap();
        let mut journal = ActiveJournal::create(&Vfs::Os, &db_path, 1).unwrap();
        journal.record_page(0, &[1u8; PAGE_SIZE]).unwrap();
        journal.sync().unwrap();
        FAIL_COMMIT.with(|f| f.set(true));
        assert!(journal.commit().is_err());
        FAIL_COMMIT.with(|f| f.set(false));
        let db = Vfs::Os.open(&db_path, OpenMode::ReadWrite).unwrap();
        assert_eq!(journal.rollback_into(&db).unwrap(), 1);
        assert_eq!(std::fs::read(&db_path).unwrap()[0], 1);
    }
}
