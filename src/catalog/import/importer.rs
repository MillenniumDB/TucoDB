use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
#[cfg(feature = "os-fs")]
use std::fs::File;
use std::hash::{BuildHasher, Hasher};
#[cfg(feature = "os-fs")]
use std::io::BufReader;
use std::io::{self, BufRead, BufWriter, Read, Write};
use std::ops::BitXor;
use std::path::{Path, PathBuf};

use crate::platform::time::Instant;

/// Fast non-cryptographic FxHash `BuildHasher` for bulk-import interning maps.
#[derive(Default, Clone, Copy)]
struct FxBuildHasher;

struct FxHasher {
    hash: u64,
}

impl BuildHasher for FxBuildHasher {
    type Hasher = FxHasher;

    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        FxHasher { hash: 0 }
    }
}

impl FxHasher {
    const K: u64 = 0x517cc1b727220a95;

    #[inline]
    fn add_to_hash(&mut self, i: u64) {
        self.hash = self.hash.rotate_left(5).bitxor(i).wrapping_mul(Self::K);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        // SplitMix64 avalanche finalizer so entropy in upper bytes (e.g. big-endian
        // offsets in Record<9>) mixes uniformly into both low (h1) and high (h2) SwissTable bits.
        let mut z = self.hash;
        z ^= z >> 30;
        z = z.wrapping_mul(0xbf58476d1ce4e5b9);
        z ^= z >> 27;
        z = z.wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        while bytes.len() >= 8 {
            let chunk = u64::from_ne_bytes(bytes[..8].try_into().unwrap());
            self.add_to_hash(chunk);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let chunk = u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as u64;
            self.add_to_hash(chunk);
            bytes = &bytes[4..];
        }
        if bytes.len() >= 2 {
            let chunk = u16::from_ne_bytes(bytes[..2].try_into().unwrap()) as u64;
            self.add_to_hash(chunk);
            bytes = &bytes[2..];
        }
        if let Some(&b) = bytes.first() {
            self.add_to_hash(b as u64);
        }
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add_to_hash(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add_to_hash(i as u64);
    }
}

type FastHashMap<K, V> = HashMap<K, V, FxBuildHasher>;

trait ExtStore<'a> {
    fn get(&self, bytes: &[u8]) -> Option<u64>;
    fn insert(&mut self, bytes: Cow<'a, [u8]>, offset: u64);
}

struct BorrowedExtStore<'a>(FastHashMap<Cow<'a, [u8]>, u64>);

impl<'a> ExtStore<'a> for BorrowedExtStore<'a> {
    #[inline]
    fn get(&self, bytes: &[u8]) -> Option<u64> {
        self.0.get(bytes).copied()
    }

    #[inline]
    fn insert(&mut self, bytes: Cow<'a, [u8]>, offset: u64) {
        self.0.insert(bytes, offset);
    }
}

struct OwnedExtStore(FastHashMap<Box<[u8]>, u64>);

impl<'a> ExtStore<'a> for OwnedExtStore {
    #[inline]
    fn get(&self, bytes: &[u8]) -> Option<u64> {
        self.0.get(bytes).copied()
    }

    #[inline]
    fn insert(&mut self, bytes: Cow<'a, [u8]>, offset: u64) {
        let boxed: Box<[u8]> = match bytes {
            Cow::Borrowed(b) => Box::from(b),
            Cow::Owned(v) => v.into_boxed_slice(),
        };
        self.0.insert(boxed, offset);
    }
}

#[inline]
fn cow_str_to_bytes(s: Cow<'_, str>) -> Cow<'_, [u8]> {
    match s {
        Cow::Borrowed(b) => Cow::Borrowed(b.as_bytes()),
        Cow::Owned(o) => Cow::Owned(o.into_bytes()),
    }
}

use crate::catalog::header::*;
use crate::catalog::import::disk_vector::DiskVector;
use crate::catalog::import::external_writer::ExternalWriter;
use crate::catalog::import::lexer::{Lexer, Token};
use crate::catalog::node_name::NodeName;
use crate::catalog::stats::{StatType, TensorStoreHeader, TensorTypes, check_name_len};
use crate::catalog::strings::hash64;
use crate::catalog::tensor::{TensorType, parse_tensor_args, string_tensor_syntax_error};
use crate::catalog::value::{DateTime, Decimal, Value, ValueDiskType};
use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::Record;
use crate::storage::bplus_tree::bulk_load::{DictCountStat, NoStat};
use crate::storage::extent::{
    self, DIR_ENTRIES_PER_PAGE, DIR_ENTRY_SIZE, EXTENT_CAP_PAGES, ExtentEntry, NO_FREE_SLOT,
    SLOT_RECORD_SIZE, encode_alive_record, encode_free_record,
};
use crate::storage::file::{FileLockError, existing_database_reason, resolve_db_path_in};
use crate::storage::page::PAGE_SIZE;
use crate::storage::vfs::{DbFile, OpenMode, Vfs};

/// Sequential `std::io::Write` adapter over a [`DbFile`] using positioned writes so buffered
/// bulk output works identically on `Vfs::Os`, `Vfs::Memory`, and `Vfs::Custom` (e.g. OPFS).
pub(crate) struct DbFileWriter {
    file: DbFile,
    pos: u64,
}

impl DbFileWriter {
    pub(crate) fn new(file: DbFile) -> Self {
        Self { file, pos: 0 }
    }

    pub(crate) fn into_file(self) -> DbFile {
        self.file
    }
}

impl Write for DbFileWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write_all_at(buf, self.pos)?;
        self.pos += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Spills the tensors of one class during parsing, in slot order, to two temporary files next
/// to the target database file: the vector bytes and the slot records. They are laid out as
/// extents in the database file after the B+trees, then removed.
pub(crate) struct BulkTensorWriter {
    vec_writer: BufWriter<DbFileWriter>,
    rec_writer: BufWriter<DbFileWriter>,
    pub(crate) slot_count: u32,
}

/// The two spill files of `(key_id, ty, is_edge)` next to `db_file_path` in `parent_dir`.
pub(crate) fn tensor_spill_paths(
    parent_dir: &Path,
    db_file_path: &Path,
    key_id: u32,
    ty: TensorType,
    is_edge: bool,
) -> [PathBuf; 2] {
    let kind = if is_edge { "edge" } else { "node" };
    let stem = db_file_path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_else(|| Cow::Borrowed("db"));
    let tag = format!("k{key_id}_{}_{kind}", ty.file_tag());
    [
        parent_dir.join(format!(".{stem}.import-tensor-{tag}.vec")),
        parent_dir.join(format!(".{stem}.import-tensor-{tag}.rec")),
    ]
}

/// The 2-byte sort prefix of an external string (zero-padded: external strings may be shorter
/// than 2 bytes when they end in U+0000, see `Value::str_fits_inline`).
fn ext_prefix(bytes: &[u8]) -> [u8; 2] {
    [
        bytes.first().copied().unwrap_or(0),
        bytes.get(1).copied().unwrap_or(0),
    ]
}

impl BulkTensorWriter {
    pub(crate) fn create(vfs: &Vfs, paths: &[PathBuf; 2]) -> Result<Self> {
        let vec_file = vfs.open(&paths[0], OpenMode::CreateTruncate)?;
        let rec_file = vfs.open(&paths[1], OpenMode::CreateTruncate)?;
        Ok(Self {
            vec_writer: BufWriter::with_capacity(256 * 1024, DbFileWriter::new(vec_file)),
            rec_writer: BufWriter::with_capacity(64 * 1024, DbFileWriter::new(rec_file)),
            slot_count: 0,
        })
    }

    pub(crate) fn append(&mut self, entity_id: u64, raw_bytes: &[u8], norm: f64) -> Result<u32> {
        let slot_id = self.slot_count;
        self.slot_count = self.slot_count.checked_add(1).ok_or_else(|| {
            DatabaseError::QueryExecution("Tensor slot count overflow during bulk import".into())
        })?;
        self.vec_writer.write_all(raw_bytes)?;
        self.rec_writer
            .write_all(&encode_alive_record(entity_id, norm))?;
        Ok(slot_id)
    }

    /// Flushes the spill files and returns them (vectors, records) for reading back.
    pub(crate) fn into_files(self) -> Result<(DbFile, DbFile)> {
        let take = |w: BufWriter<DbFileWriter>| -> Result<DbFile> {
            Ok(w.into_inner().map_err(|e| e.into_error())?.into_file())
        };
        Ok((take(self.vec_writer)?, take(self.rec_writer)?))
    }
}

/// Writes the tensors of one class, spilled by a [`BulkTensorWriter`] (`n` slots in `vecs` and
/// `recs`), as consecutive extents of up to [`EXTENT_CAP_PAGES`] vector pages starting at page
/// `page`, followed by its directory pages. `discarded` (sorted) are slots whose property was
/// overwritten later in the input: they are written as free. Returns the store header and the
/// next page.
pub(crate) fn write_tensor_extents(
    out: &mut impl Write,
    mut page: u32,
    s: usize,
    n: u32,
    vecs: &DbFile,
    recs: &DbFile,
    discarded: &[u32],
) -> Result<(TensorStoreHeader, u32)> {
    let mut entries: Vec<ExtentEntry> = Vec::new();
    let mut slot = 0u32;
    let mut copy_buf = vec![0u8; 1 << 20];
    while slot < n {
        let remaining = n - slot;
        let need =
            ((remaining as u64 * s as u64).div_ceil(PAGE_SIZE as u64) as u32).min(EXTENT_CAP_PAGES);
        let data_pages = extent::data_pages(s, need);
        let capacity = extent::capacity(s, data_pages);
        let used = capacity.min(remaining);
        let header_pages = extent::header_pages(capacity);

        let mut header = vec![0u8; header_pages as usize * PAGE_SIZE];
        recs.read_exact_at(
            &mut header[..used as usize * SLOT_RECORD_SIZE],
            slot as u64 * SLOT_RECORD_SIZE as u64,
        )?;
        // Free slots, in order: the discarded ones of this extent, then the unused tail.
        let lo = discarded.partition_point(|&d| d < slot);
        let hi = discarded.partition_point(|&d| d < slot + used);
        let free: Vec<u32> = discarded[lo..hi]
            .iter()
            .map(|&d| d - slot)
            .chain(used..capacity)
            .collect();
        for (i, &local) in free.iter().enumerate() {
            let next = free.get(i + 1).copied().unwrap_or(NO_FREE_SLOT);
            let off = local as usize * SLOT_RECORD_SIZE;
            header[off..off + SLOT_RECORD_SIZE].copy_from_slice(&encode_free_record(next));
        }
        out.write_all(&header)?;

        let mut left = used as u64 * s as u64;
        let mut src = slot as u64 * s as u64;
        while left > 0 {
            let len = left.min(copy_buf.len() as u64) as usize;
            vecs.read_exact_at(&mut copy_buf[..len], src)?;
            out.write_all(&copy_buf[..len])?;
            (src, left) = (src + len as u64, left - len as u64);
        }
        let pad = data_pages as u64 * PAGE_SIZE as u64 - used as u64 * s as u64;
        io::copy(&mut io::repeat(0).take(pad), out)?;

        entries.push(ExtentEntry {
            first_slot: slot,
            start_page: page,
            data_pages,
            capacity,
            alive: used - (hi - lo) as u32,
            free_head: free.first().copied().unwrap_or(NO_FREE_SLOT),
        });
        page += header_pages + data_pages;
        slot = slot.checked_add(capacity).ok_or_else(|| {
            DatabaseError::QueryExecution("Tensor slot count overflow during bulk import".into())
        })?;
    }

    let dir_root = if entries.is_empty() { 0 } else { page };
    let chunks: Vec<&[ExtentEntry]> = entries.chunks(DIR_ENTRIES_PER_PAGE).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        let mut buf = [0u8; PAGE_SIZE];
        let next = if i + 1 < chunks.len() { page + 1 } else { 0 };
        buf[0..4].copy_from_slice(&next.to_le_bytes());
        buf[4..8].copy_from_slice(&(chunk.len() as u32).to_le_bytes());
        for (j, e) in chunk.iter().enumerate() {
            let (_, off) = extent::dir_entry_position(j);
            buf[off..off + DIR_ENTRY_SIZE].copy_from_slice(&e.encode());
        }
        out.write_all(&buf)?;
        page += 1;
    }
    Ok((
        TensorStoreHeader {
            next_slot: slot,
            dir_root,
        },
        page,
    ))
}

/// Configuration options for bulk import.
#[derive(Debug, Clone)]
pub struct ImportConfig {
    /// Directory for temporary sort spillover files. If None, in-memory vectors are used.
    /// It is on the importer's [`Vfs`], like the database.
    pub temp_dir: Option<PathBuf>,
    /// Memory threshold in tuples before spilling to disk.
    pub mem_limit_tuples: usize,
}

impl Default for ImportConfig {
    fn default() -> Self {
        Self {
            temp_dir: None,
            mem_limit_tuples: 2_000_000,
        }
    }
}

/// Per-B+Tree timing breakdown collected during bulk import.
#[derive(Debug, Clone)]
pub struct BptTreeTiming {
    pub name: &'static str,
    pub sort_secs: f64,
    pub write_secs: f64,
    pub pages: u32,
}

/// Phase-level timing breakdown collected during bulk import.
#[derive(Debug, Clone, Default)]
pub struct ImportTimings {
    pub read_secs: f64,
    pub bytes_read: u64,
    pub parse_secs: f64,
    pub ext2id_prep_secs: f64,
    pub bpt_sort_secs: f64,
    pub bpt_write_secs: f64,
    pub finalize_secs: f64,
    pub trees: Vec<BptTreeTiming>,
}

/// Statistics reported upon import completion.
#[derive(Debug, Clone, Default)]
pub struct ImportSummary {
    pub node_count: u64,
    pub edge_count: u64,
    pub node_label_count: u64,
    pub node_key_count: u64,
    pub edge_key_count: u64,
    pub total_pages: u32,
    pub parsing_errors: u64,
    pub error_messages: Vec<String>,
    pub timings: ImportTimings,
}

/// How many B+Trees an import builds once the input is read.
pub const IMPORT_TREES: usize = 14;

/// A vector to sort records in, which spills where the configuration says.
fn sort_vector<const N: usize>(config: &ImportConfig, vfs: &Vfs) -> Result<DiskVector<N>> {
    match (&config.temp_dir, vfs) {
        (None, _) => Ok(DiskVector::new_in_memory()),
        #[cfg(feature = "os-fs")]
        (Some(dir), Vfs::Os) => DiskVector::new_with_temp_dir(dir, config.mem_limit_tuples),
        (Some(dir), _) => Ok(DiskVector::new_with_vfs_dir(
            vfs.clone(),
            dir,
            config.mem_limit_tuples,
        )),
    }
}

/// Orchestrates end-to-end bulk import from Quad Model text streams into graph database files.
pub struct BulkImporter {
    config: ImportConfig,
    vfs: Vfs,
    label2id: FastHashMap<String, u32>,
    key2id: FastHashMap<String, u32>,
    labels_vec: Vec<String>,
    keys_vec: Vec<String>,
    node_name2id: FastHashMap<Record<9>, u64>,

    node_count: u64,
    edge_count: u64,
    node_label_count: u64,
    node_key_count: u64,
    edge_key_count: u64,
    parsing_errors: u64,
    error_messages: Vec<String>,

    node_name: DiskVector<15>,
    node_label: DiskVector<10>,
    node_key_value: DiskVector<19>,
    edge_key_value: DiskVector<19>,
    from_to_label_edge: DiskVector<22>,
    ext2id: DiskVector<16>,

    tensor_types: TensorTypes,
    /// By `(key_id, ty, is_edge)`.
    tensor_writers: HashMap<(u32, TensorType, bool), BulkTensorWriter>,
    /// Tensor slots whose property value was overwritten by a later value for the same
    /// (entity, key), grouped by `(key_id, ty, is_edge)`; they are put on the free list.
    discarded_tensor_slots: HashMap<(u32, TensorType, bool), Vec<u32>>,
    graph_dir: PathBuf,
    /// Files and folders this import created or claimed, removed again if it fails.
    output: ImportOutput,
    on_tree: Option<Box<dyn FnMut(usize) + Send>>,
}

/// What an import has written so far, so a failed import can restore the target to how it was.
#[derive(Debug, Default)]
struct ImportOutput {
    /// Set once the target passed the emptiness check and `graph.db` is ours to write.
    claimed: bool,
    db_file_path: PathBuf,
    /// `graph.db` existed (empty) before the import; it is emptied rather than removed.
    db_file_preexisted: bool,
    /// The graph folder was created by this import.
    created_dir: bool,
    /// The folders this import created, outermost first (synced at the end, S11).
    new_dirs: Vec<PathBuf>,
    /// Temporary tensor spill files, removed when the import ends either way.
    spill_files: Vec<PathBuf>,
}

impl BulkImporter {
    /// Creates a new `BulkImporter` targeting the default [`Vfs`] (`Vfs::Os` on native builds,
    /// `Vfs::Memory` when `os-fs` is disabled).
    pub fn new(config: ImportConfig) -> Result<Self> {
        Self::new_with_vfs(config, Vfs::default())
    }

    /// Creates a new `BulkImporter` that writes the database (and its temporary tensor spill files) onto `vfs`.
    pub fn new_with_vfs(config: ImportConfig, vfs: Vfs) -> Result<Self> {
        let node_name = sort_vector(&config, &vfs)?;
        let node_label = sort_vector(&config, &vfs)?;
        let node_key_value = sort_vector(&config, &vfs)?;
        let edge_key_value = sort_vector(&config, &vfs)?;
        let from_to_label_edge = sort_vector(&config, &vfs)?;
        let ext2id = sort_vector(&config, &vfs)?;

        Ok(Self {
            config,
            vfs,
            label2id: FastHashMap::default(),
            key2id: FastHashMap::default(),
            labels_vec: Vec::new(),
            keys_vec: Vec::new(),
            node_name2id: FastHashMap::default(),
            node_count: 0,
            edge_count: 0,
            node_label_count: 0,
            node_key_count: 0,
            edge_key_count: 0,
            parsing_errors: 0,
            error_messages: Vec::new(),
            node_name,
            node_label,
            node_key_value,
            edge_key_value,
            from_to_label_edge,
            ext2id,
            tensor_types: TensorTypes::default(),
            tensor_writers: HashMap::new(),
            discarded_tensor_slots: HashMap::new(),
            graph_dir: PathBuf::new(),
            output: ImportOutput::default(),
            on_tree: None,
        })
    }

    /// Calls `hook` with how many of the [`IMPORT_TREES`] are built: 0 once the whole input is
    /// read, then after each one. For progress reports.
    pub fn on_tree_built(&mut self, hook: impl FnMut(usize) + Send + 'static) {
        self.on_tree = Some(Box::new(hook));
    }

    pub fn config(&self) -> &ImportConfig {
        &self.config
    }

    /// Opens the target database file for a fresh import. Imports only go into a new or empty
    /// file: the file is locked for the whole import (like an open database) and must be empty,
    /// with no leftover rollback journal, so nothing from an older database survives.
    fn init_db_writer<P: AsRef<Path>>(&mut self, db_path: P) -> Result<BufWriter<DbFileWriter>> {
        let (parent_dir, db_file_path) = resolve_db_path_in(&self.vfs, db_path.as_ref())?;
        let new_dirs = self.vfs.missing_dirs(&parent_dir);
        self.vfs.create_dir_all(&parent_dir)?;
        self.output.created_dir = !new_dirs.is_empty();
        self.output.new_dirs = new_dirs;
        self.graph_dir = parent_dir;
        let db_file_preexisted = self.vfs.exists(&db_file_path);
        let db_file = self.vfs.open(&db_file_path, OpenMode::ReadWriteCreate)?;
        if !db_file_preexisted {
            // Ours to remove if the checks below or the import fail.
            self.output.db_file_path = db_file_path.clone();
            self.output.claimed = true;
        }
        match db_file.try_lock(false) {
            Ok(()) => {}
            Err(FileLockError::WouldBlock) => {
                return Err(DatabaseError::DatabaseLocked(db_file_path));
            }
            Err(FileLockError::Io(e)) => return Err(DatabaseError::Io(e)),
        }
        let db_len = db_file.len()?;
        if let Some(reason) = existing_database_reason(&self.vfs, &db_file_path, db_len)? {
            return Err(DatabaseError::ImportTargetExists(db_file_path, reason));
        }
        self.output.claimed = true;
        self.output.db_file_path = db_file_path;
        self.output.db_file_preexisted = db_file_preexisted;

        let mut db_writer = BufWriter::with_capacity(4 * 1024 * 1024, DbFileWriter::new(db_file));

        // Reserve Page 0 (placeholder 4096 zeroed bytes)
        let page0_buf = [0u8; PAGE_SIZE];
        db_writer.write_all(&page0_buf)?;
        Ok(db_writer)
    }

    /// Runs one import; if it fails, removes what it wrote so the target is as before and a
    /// retry is not rejected as an existing database.
    fn run_import(
        &mut self,
        import: impl FnOnce(&mut Self) -> Result<ImportSummary>,
    ) -> Result<ImportSummary> {
        let result = import(self);
        if result.is_err() {
            self.discard_partial_import();
        }
        result
    }

    fn discard_partial_import(&mut self) {
        // Close spill-file handles before deleting the files.
        self.tensor_writers.clear();
        let out = std::mem::take(&mut self.output);
        if !out.claimed {
            return;
        }
        for path in &out.spill_files {
            let _ = self.vfs.remove_file(path);
        }
        if out.db_file_preexisted {
            if let Ok(f) = self.vfs.open(&out.db_file_path, OpenMode::ReadWrite)
                && f.try_lock(false).is_ok()
            {
                let _ = f.set_len(0);
            }
        } else {
            let _ = self.vfs.remove_file(&out.db_file_path);
        }
        #[cfg(feature = "os-fs")]
        if matches!(self.vfs, Vfs::Os) {
            // Remove newly created parent directories deepest-first (only succeeds if empty).
            for dir in out.new_dirs.iter().rev() {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }

    /// Performs the bulk import from `input_text` into `db_path` (a graph folder containing
    /// `graph.db` and sibling tensor files, or an explicit `.db` file path).
    pub fn import_from_str<P: AsRef<Path>>(
        &mut self,
        input_text: &str,
        db_path: P,
    ) -> Result<ImportSummary> {
        self.run_import(|this| this.import_from_str_inner(input_text, db_path.as_ref()))
    }

    fn import_from_str_inner(&mut self, input_text: &str, db_path: &Path) -> Result<ImportSummary> {
        // A UTF-8 byte order mark is not part of the first line.
        let input_text = input_text.strip_prefix('\u{feff}').unwrap_or(input_text);
        let mut db_writer = self.init_db_writer(db_path)?;
        let mut external_writer = ExternalWriter::new(PAGE_SIZE as u64);

        // Phase 1: Parse input tokens (borrowing external strings directly from `input_text`)
        let t_parse = Instant::now();
        let mut ext_store = if input_text.len() > 64 * 1024 {
            self.node_name2id
                .reserve((input_text.len() / 1024).min(4_000_000));
            BorrowedExtStore(FastHashMap::with_capacity_and_hasher(
                (input_text.len() / 256).min(4_000_000),
                FxBuildHasher,
            ))
        } else {
            BorrowedExtStore(FastHashMap::default())
        };
        let mut edge_props_buf: Vec<[u8; 19]> = Vec::with_capacity(16);
        self.parse_quad_model_chunk(
            input_text,
            1,
            &mut ext_store,
            &mut edge_props_buf,
            &mut db_writer,
            &mut external_writer,
        )?;
        drop(ext_store);

        self.finish_import_after_parse(
            db_writer,
            external_writer,
            0.0,
            input_text.len() as u64,
            t_parse.elapsed().as_secs_f64(),
        )
    }

    /// Performs a streaming bulk import from a `.qm`, `.qm.bz2`, `.qm.gz`, `.qm.zst`, or `.qm.xz`
    /// file on disk into `db_path` (a graph folder containing `graph.db`, or an explicit `.db`
    /// file path), reading line-aligned 4 MB chunks without loading the entire file into RAM.
    #[cfg(feature = "os-fs")]
    pub fn import_from_file<P: AsRef<Path>, Q: AsRef<Path>>(
        &mut self,
        input_path: P,
        db_path: Q,
    ) -> Result<ImportSummary> {
        const CHUNK_TARGET_BYTES: usize = 4 * 1024 * 1024;
        const MIN_BUF_BYTES: usize = 8 * 1024;

        let file = File::open(input_path)?;
        let size_hint = file.metadata().ok().map(|m| m.len());
        let buf_cap = size_hint
            .map(|s| usize::try_from(s).unwrap_or(CHUNK_TARGET_BYTES))
            .unwrap_or(CHUNK_TARGET_BYTES)
            .clamp(MIN_BUF_BYTES, CHUNK_TARGET_BYTES);
        let mut file_reader = BufReader::with_capacity(buf_cap, file);
        let (mut reader, format) =
            crate::catalog::import::decompress::AutoDecompressReader::wrap(&mut file_reader)?;
        let effective_hint = match format {
            crate::catalog::import::decompress::CompressionFormat::Plain => size_hint,
            _ => size_hint.map(|s| s.saturating_mul(4)),
        };
        self.run_import(|this| {
            this.import_from_reader_inner(&mut reader, db_path, CHUNK_TARGET_BYTES, effective_hint)
        })
    }

    /// Performs a streaming bulk import from any [`BufRead`] source (plain `.qm`, `.qm.bz2`,
    /// `.qm.gz`, `.qm.zst`, or `.qm.xz` via magic-byte detection — including `stdin`, HTTP
    /// streams, or a `BufReader<File>`), reading line-aligned chunks without buffering the entire
    /// input stream in memory.
    pub fn import_from_reader<R: BufRead, P: AsRef<Path>>(
        &mut self,
        reader: &mut R,
        db_path: P,
    ) -> Result<ImportSummary> {
        const CHUNK_TARGET_BYTES: usize = 4 * 1024 * 1024;
        let (mut decompressed, _) =
            crate::catalog::import::decompress::AutoDecompressReader::wrap(reader)?;
        self.run_import(|this| {
            this.import_from_reader_inner(&mut decompressed, db_path, CHUNK_TARGET_BYTES, None)
        })
    }

    #[doc(hidden)]
    pub fn import_from_reader_with_chunk_size<R: BufRead, P: AsRef<Path>>(
        &mut self,
        reader: &mut R,
        db_path: P,
        chunk_target_bytes: usize,
    ) -> Result<ImportSummary> {
        self.run_import(|this| {
            this.import_from_reader_inner(reader, db_path, chunk_target_bytes, None)
        })
    }

    fn import_from_reader_inner<R: BufRead, P: AsRef<Path>>(
        &mut self,
        reader: &mut R,
        db_path: P,
        chunk_target_bytes: usize,
        size_hint: Option<u64>,
    ) -> Result<ImportSummary> {
        let chunk_target_bytes = chunk_target_bytes.max(1);
        let mut db_writer = self.init_db_writer(db_path)?;
        let mut external_writer = ExternalWriter::new(PAGE_SIZE as u64);

        let mut ext_store = if let Some(hint) = size_hint
            && hint > 64 * 1024
        {
            let node_cap = usize::try_from(hint / 1024)
                .unwrap_or(4_000_000)
                .min(4_000_000);
            let ext_cap = usize::try_from(hint / 256)
                .unwrap_or(4_000_000)
                .min(4_000_000);
            self.node_name2id.reserve(node_cap);
            OwnedExtStore(FastHashMap::with_capacity_and_hasher(
                ext_cap,
                FxBuildHasher,
            ))
        } else {
            OwnedExtStore(FastHashMap::default())
        };
        let mut edge_props_buf: Vec<[u8; 19]> = Vec::with_capacity(16);
        let chunk_init_cap = size_hint
            .and_then(|s| usize::try_from(s).ok())
            .map_or(chunk_target_bytes, |s| s.min(chunk_target_bytes))
            .min(4 * 1024 * 1024)
            + 4096;
        // Raw bytes: lines are only split on b'\n' (never part of a multi-byte UTF-8 sequence),
        // and each chunk is validated once, so a line with invalid UTF-8 can be skipped.
        let mut chunk: Vec<u8> = Vec::with_capacity(chunk_init_cap);
        let mut current_line = 1usize;
        let mut bytes_read = 0u64;
        let mut read_secs = 0.0f64;
        let mut parse_secs = 0.0f64;

        loop {
            chunk.clear();
            let t_read = Instant::now();
            while chunk.len() < chunk_target_bytes {
                let n = reader.read_until(b'\n', &mut chunk)?;
                if n == 0 {
                    break;
                }
                bytes_read += n as u64;
            }
            read_secs += t_read.elapsed().as_secs_f64();

            if chunk.is_empty() {
                break;
            }

            let t_parse = Instant::now();
            let mut rest: &[u8] = &chunk;
            if current_line == 1 && bytes_read == chunk.len() as u64 {
                // First chunk: a UTF-8 byte order mark is not part of the first line.
                rest = rest.strip_prefix(b"\xef\xbb\xbf").unwrap_or(rest);
            }
            while !rest.is_empty() {
                let (valid, bad_line) = match std::str::from_utf8(rest) {
                    Ok(text) => (text, None),
                    Err(e) => {
                        // Parse the whole lines before the invalid byte, then skip its line.
                        let bad = e.valid_up_to();
                        let line_start = rest[..bad]
                            .iter()
                            .rposition(|&b| b == b'\n')
                            .map_or(0, |i| i + 1);
                        let line_end = rest[bad..]
                            .iter()
                            .position(|&b| b == b'\n')
                            .map_or(rest.len(), |i| bad + i + 1);
                        let valid = std::str::from_utf8(&rest[..line_start])
                            .expect("prefix before the first invalid byte is valid UTF-8");
                        (valid, Some((bad - line_start, line_end)))
                    }
                };
                if !valid.is_empty() {
                    current_line = self.parse_quad_model_chunk(
                        valid,
                        current_line,
                        &mut ext_store,
                        &mut edge_props_buf,
                        &mut db_writer,
                        &mut external_writer,
                    )?;
                }
                let Some((column_byte, line_end)) = bad_line else {
                    break;
                };
                self.record_parse_error(
                    current_line,
                    format!(
                        "Invalid UTF-8 at byte {} of the line; line skipped",
                        column_byte + 1
                    ),
                );
                current_line += 1;
                rest = &rest[line_end..];
            }
            parse_secs += t_parse.elapsed().as_secs_f64();
        }
        drop(ext_store);
        drop(chunk);

        self.finish_import_after_parse(
            db_writer,
            external_writer,
            read_secs,
            bytes_read,
            parse_secs,
        )
    }

    fn finish_import_after_parse(
        &mut self,
        mut db_writer: BufWriter<DbFileWriter>,
        mut external_writer: ExternalWriter,
        read_secs: f64,
        bytes_read: u64,
        mut parse_secs: f64,
    ) -> Result<ImportSummary> {
        let t_flush = Instant::now();

        let (first_str_page, last_str_page) = external_writer.finish(&mut db_writer)?;
        parse_secs += t_flush.elapsed().as_secs_f64();

        // Finalize stream appends (ext2id records were already emitted on external-string interning)
        let t_ext2id = Instant::now();
        self.ext2id.finish_appends()?;
        self.node_name.finish_appends()?;
        self.node_label.finish_appends()?;
        self.node_key_value.finish_appends()?;
        self.edge_key_value.finish_appends()?;
        self.from_to_label_edge.finish_appends()?;
        let ext2id_prep_secs = t_ext2id.elapsed().as_secs_f64();

        // Phase 2 & 3: Permute, Sort & Bulk-load the 14 B+Trees
        let mut current_page = if last_str_page > 0 {
            last_str_page + 1
        } else {
            1
        };
        let mut timings = ImportTimings {
            read_secs,
            bytes_read,
            parse_secs,
            ext2id_prep_secs,
            trees: Vec::with_capacity(IMPORT_TREES),
            ..Default::default()
        };
        let mut on_tree = self.on_tree.take().unwrap_or_else(|| Box::new(|_| {}));
        on_tree(0);
        let mut record_tree = |name: &'static str, sort_s: f64, write_s: f64, pages: u32| {
            timings.bpt_sort_secs += sort_s;
            timings.bpt_write_secs += write_s;
            timings.trees.push(BptTreeTiming {
                name,
                sort_secs: sort_s,
                write_secs: write_s,
                pages,
            });
            on_tree(timings.trees.len());
        };

        // 1. ext2id: Bpt<16> (unique records emitted on external-string miss)
        let p_ext2id: [usize; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let (r_ext, s, w) = self.ext2id.create_bpt_timed_opts(
            &mut db_writer,
            &p_ext2id,
            current_page,
            NoStat,
            false,
            true,
        )?;
        let bpt_ext2id = r_ext.root_page_number;
        current_page += r_ext.total_pages;
        record_tree("ext2id", s, w, r_ext.total_pages);

        // 2. node_name: Bpt<15> -> Node(6) + Name(9) (already strictly sorted by monotonic NodeId)
        let p_node_name: [usize; 15] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14];
        let (r_nn, s, w) = self.node_name.create_bpt_timed_opts(
            &mut db_writer,
            &p_node_name,
            current_page,
            NoStat,
            true,
            true,
        )?;
        let bpt_node_name = r_nn.root_page_number;
        current_page += r_nn.total_pages;
        record_tree("node_name", s, w, r_nn.total_pages);

        // 3. name_node: Bpt<15> -> Name(9) + Node(6) (unique NodeId per entry)
        let p_name_node: [usize; 15] = [6, 7, 8, 9, 10, 11, 12, 13, 14, 0, 1, 2, 3, 4, 5];
        let (r_nm, s, w) = self.node_name.create_bpt_timed_opts(
            &mut db_writer,
            &p_name_node,
            current_page,
            NoStat,
            false,
            true,
        )?;
        let bpt_name_node = r_nm.root_page_number;
        current_page += r_nm.total_pages;
        record_tree("name_node", s, w, r_nm.total_pages);

        // 4. node_label: Bpt<10> -> Node(6) + Label(4)
        let p_node_label: [usize; 10] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
        let (r_nl, s, w) = self.node_label.create_bpt_timed_opts(
            &mut db_writer,
            &p_node_label,
            current_page,
            NoStat,
            false,
            false,
        )?;
        self.node_label_count = self.node_label.len();
        let bpt_node_label = r_nl.root_page_number;
        current_page += r_nl.total_pages;
        record_tree("node_label", s, w, r_nl.total_pages);

        // 5. label_node: Bpt<10> -> Label(4) + Node(6) (already deduped in node_label)
        let p_label_node: [usize; 10] = [6, 7, 8, 9, 0, 1, 2, 3, 4, 5];
        let mut label_stat = DictCountStat::new();
        let (r_ln, s, w) = self.node_label.create_bpt_timed_opts(
            &mut db_writer,
            &p_label_node,
            current_page,
            &mut label_stat,
            false,
            true,
        )?;
        label_stat.finish();
        let bpt_label_node = r_ln.root_page_number;
        current_page += r_ln.total_pages;
        record_tree("label_node", s, w, r_ln.total_pages);

        // 6. node_key_value: Bpt<19> -> Node(6) + Key(4) + Value(9)
        let p_nkv: [usize; 19] = [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
        ];
        // A (Node, Key) repeated in the input is an upsert: the value appended last wins, as with
        // a runtime SET. Sort stably by the 10-byte (Node, Key) prefix and keep the last record.
        let mut discarded_nkv: Vec<[u8; 19]> = Vec::new();
        let (r_nkv, s, w) = self.node_key_value.create_bpt_keep_last_timed(
            &mut db_writer,
            &p_nkv,
            current_page,
            NoStat,
            10,
            &mut |rec| {
                if Value::decode_tensor_record(&Record::new(rec[10..19].try_into().unwrap()))
                    .is_some()
                {
                    discarded_nkv.push(*rec);
                }
            },
        )?;
        for rec in &discarded_nkv {
            self.note_discarded_property(rec, false);
        }
        self.node_key_count = self.node_key_value.len();
        let bpt_node_key_value = r_nkv.root_page_number;
        current_page += r_nkv.total_pages;
        record_tree("node_key_value", s, w, r_nkv.total_pages);

        // 7. key_value_node: Bpt<19> -> Key(4) + Value(9) + Node(6) (already deduped in node_key_value)
        let p_kvn: [usize; 19] = [
            6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 0, 1, 2, 3, 4, 5,
        ];
        let mut node_key_stat = DictCountStat::new();
        let (r_kvn, s, w) = self.node_key_value.create_bpt_timed_opts(
            &mut db_writer,
            &p_kvn,
            current_page,
            &mut node_key_stat,
            false,
            true,
        )?;
        node_key_stat.finish();
        let bpt_key_value_node = r_kvn.root_page_number;
        current_page += r_kvn.total_pages;
        record_tree("key_value_node", s, w, r_kvn.total_pages);

        // 8. edge_key_value: Bpt<19> -> Edge(6) + Key(4) + Value(9) (already sorted & deduped per edge)
        let p_ekv: [usize; 19] = [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
        ];
        let (r_ekv, s, w) = self.edge_key_value.create_bpt_timed_opts(
            &mut db_writer,
            &p_ekv,
            current_page,
            NoStat,
            true,
            true,
        )?;
        let bpt_edge_key_value = r_ekv.root_page_number;
        current_page += r_ekv.total_pages;
        record_tree("edge_key_value", s, w, r_ekv.total_pages);

        // 9. key_value_edge: Bpt<19> -> Key(4) + Value(9) + Edge(6) (already deduped per edge)
        let p_kve: [usize; 19] = [
            6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 0, 1, 2, 3, 4, 5,
        ];
        let mut edge_key_stat = DictCountStat::new();
        let (r_kve, s, w) = self.edge_key_value.create_bpt_timed_opts(
            &mut db_writer,
            &p_kve,
            current_page,
            &mut edge_key_stat,
            false,
            true,
        )?;
        edge_key_stat.finish();
        let bpt_key_value_edge = r_kve.root_page_number;
        current_page += r_kve.total_pages;
        record_tree("key_value_edge", s, w, r_kve.total_pages);

        // Edge stream initial layout: Edge(0..6) + From(6..12) + To(12..18) + Label(18..22).
        // 10. edge_from_to_label: already strictly sorted by monotonic EdgeId!
        let p_eftl: [usize; 22] = [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21,
        ];
        let (r_eftl, s, w) = self.from_to_label_edge.create_bpt_timed_opts(
            &mut db_writer,
            &p_eftl,
            current_page,
            NoStat,
            true,
            true,
        )?;
        let bpt_edge_from_to_label = r_eftl.root_page_number;
        current_page += r_eftl.total_pages;
        record_tree("edge_from_to_label", s, w, r_eftl.total_pages);

        // 11. from_to_label_edge: Bpt<22> -> From(6) + To(6) + Label(4) + Edge(6)
        let p_ftle: [usize; 22] = [
            6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 0, 1, 2, 3, 4, 5,
        ];
        let (r_ftle, s, w) = self.from_to_label_edge.create_bpt_timed_opts(
            &mut db_writer,
            &p_ftle,
            current_page,
            NoStat,
            false,
            true,
        )?;
        let bpt_from_to_label_edge = r_ftle.root_page_number;
        current_page += r_ftle.total_pages;
        record_tree("from_to_label_edge", s, w, r_ftle.total_pages);

        // 12. to_label_from_edge: Bpt<22> -> To(6) + Label(4) + From(6) + Edge(6)
        let p_tlfe: [usize; 22] = [
            12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 6, 7, 8, 9, 10, 11, 0, 1, 2, 3, 4, 5,
        ];
        let (r_tlfe, s, w) = self.from_to_label_edge.create_bpt_timed_opts(
            &mut db_writer,
            &p_tlfe,
            current_page,
            NoStat,
            false,
            true,
        )?;
        let bpt_to_label_from_edge = r_tlfe.root_page_number;
        current_page += r_tlfe.total_pages;
        record_tree("to_label_from_edge", s, w, r_tlfe.total_pages);

        // 13. label_from_to_edge: Bpt<22> -> Label(4) + From(6) + To(6) + Edge(6) (Counts edges per label)
        let p_lfte: [usize; 22] = [
            18, 19, 20, 21, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 0, 1, 2, 3, 4, 5,
        ];
        let mut edge_label_stat = DictCountStat::new();
        let (r_lfte, s, w) = self.from_to_label_edge.create_bpt_timed_opts(
            &mut db_writer,
            &p_lfte,
            current_page,
            &mut edge_label_stat,
            false,
            true,
        )?;
        edge_label_stat.finish();
        let bpt_label_from_to_edge = r_lfte.root_page_number;
        current_page += r_lfte.total_pages;
        record_tree("label_from_to_edge", s, w, r_lfte.total_pages);

        // 14. label_to_from_edge: Bpt<22> -> Label(4) + To(6) + From(6) + Edge(6)
        let p_ltfe: [usize; 22] = [
            18, 19, 20, 21, 12, 13, 14, 15, 16, 17, 6, 7, 8, 9, 10, 11, 0, 1, 2, 3, 4, 5,
        ];
        let (r_ltfe, s, w) = self.from_to_label_edge.create_bpt_timed_opts(
            &mut db_writer,
            &p_ltfe,
            current_page,
            NoStat,
            false,
            true,
        )?;
        let bpt_label_to_from_edge = r_ltfe.root_page_number;
        current_page += r_ltfe.total_pages;
        record_tree("label_to_from_edge", s, w, r_ltfe.total_pages);

        // Tensors: each class's spilled vectors become extents, then the spill files go.
        let t_finalize = Instant::now();
        let mut classes: Vec<_> = self.tensor_writers.keys().copied().collect();
        classes.sort();
        for class in classes {
            let (key_id, ty, is_edge) = class;
            let tw = self.tensor_writers.remove(&class).unwrap();
            let n = tw.slot_count;
            let (vecs, recs) = tw.into_files()?;
            let mut discarded = self
                .discarded_tensor_slots
                .remove(&class)
                .unwrap_or_default();
            discarded.sort_unstable();
            discarded.dedup();
            let s = ty.dtype.byte_len(ty.dim as usize);
            let (header, next_page) =
                write_tensor_extents(&mut db_writer, current_page, s, n, &vecs, &recs, &discarded)?;
            current_page = next_page;
            if let Some(meta) = self.tensor_types.get_mut(key_id, ty) {
                meta.set_store(is_edge, header);
            }
        }
        for path in std::mem::take(&mut self.output.spill_files) {
            self.vfs.remove_file(&path)?;
        }

        // Phase 4: Flush buffered writes and finalize Catalog Page 0 + Dictionary Continuation Pages
        let db_file = db_writer
            .into_inner()
            .map_err(|e| e.into_error())?
            .into_file();
        self.finalize_catalog(
            &db_file,
            bpt_node_name,
            bpt_name_node,
            bpt_node_label,
            bpt_label_node,
            bpt_node_key_value,
            bpt_key_value_node,
            bpt_edge_key_value,
            bpt_key_value_edge,
            bpt_edge_from_to_label,
            bpt_from_to_label_edge,
            bpt_to_label_from_edge,
            bpt_label_from_to_edge,
            bpt_label_to_from_edge,
            bpt_ext2id,
            first_str_page,
            last_str_page,
            label_stat.counts,
            edge_label_stat.counts,
            node_key_stat.counts,
            edge_key_stat.counts,
            current_page,
        )?;

        // Durable before it is reported (S11): the contents of `graph.db`, its directory entry,
        // and the folders the import created.
        let files = vec![self.output.db_file_path.clone()];
        self.vfs
            .make_new_files_durable(&files, &self.output.new_dirs)?;
        timings.finalize_secs = t_finalize.elapsed().as_secs_f64();

        let final_file_size = db_file.len()?;
        let total_pages = (final_file_size / PAGE_SIZE as u64) as u32;

        Ok(ImportSummary {
            node_count: self.node_count,
            edge_count: self.edge_count,
            node_label_count: self.node_label_count,
            node_key_count: self.node_key_count,
            edge_key_count: self.edge_key_count,
            total_pages,
            parsing_errors: self.parsing_errors,
            error_messages: self.error_messages.clone(),
            timings,
        })
    }

    /// Whether a label name may be used; if it is new and too long, records a line error and
    /// skips the rest of the line.
    fn label_name_ok(&mut self, line: usize, label: &str, lexer: &mut Lexer<'_>) -> bool {
        if self.label2id.contains_key(label) {
            return true;
        }
        match check_name_len("Label", label) {
            Ok(()) => true,
            Err(msg) => {
                self.record_parse_error(line, msg);
                lexer.skip_to_endline();
                false
            }
        }
    }

    fn get_or_create_label(&mut self, label: &str) -> u32 {
        if let Some(&id) = self.label2id.get(label) {
            id
        } else {
            let id = self.label2id.len() as u32;
            self.label2id.insert(label.to_string(), id);
            self.labels_vec.push(label.to_string());
            id
        }
    }

    fn get_or_create_key(&mut self, key: &str) -> u32 {
        if let Some(&id) = self.key2id.get(key) {
            id
        } else {
            let id = self.key2id.len() as u32;
            self.key2id.insert(key.to_string(), id);
            self.keys_vec.push(key.to_string());
            id
        }
    }

    fn get_or_create_node_id(&mut self, node_rec: Record<9>) -> Result<u64> {
        if let Some(&id) = self.node_name2id.get(&node_rec) {
            Ok(id)
        } else {
            let id = self.node_count;
            self.node_count += 1;
            self.node_name2id.insert(node_rec, id);

            let mut nn = [0u8; 15];
            nn[0] = ((id >> 40) & 0xFF) as u8;
            nn[1] = ((id >> 32) & 0xFF) as u8;
            nn[2] = ((id >> 24) & 0xFF) as u8;
            nn[3] = ((id >> 16) & 0xFF) as u8;
            nn[4] = ((id >> 8) & 0xFF) as u8;
            nn[5] = (id & 0xFF) as u8;
            nn[6..15].copy_from_slice(node_rec.as_bytes());

            self.node_name.push(Record::new(nn))?;
            Ok(id)
        }
    }

    fn intern_ext_bytes<'a, W: Write, E: ExtStore<'a>>(
        &mut self,
        bytes: Cow<'a, [u8]>,
        ext_bytes2id: &mut E,
        writer: &mut W,
        ext_writer: &mut ExternalWriter,
    ) -> Result<u64> {
        if let Some(off) = ext_bytes2id.get(bytes.as_ref()) {
            Ok(off)
        } else {
            let off = ext_writer.add_bytes(writer, bytes.as_ref())?;
            let len16 = std::cmp::min(bytes.len(), u16::MAX as usize) as u16;
            let h = hash64(bytes.as_ref());

            let mut rec = [0u8; 16];
            rec[0..2].copy_from_slice(&len16.to_be_bytes());
            rec[2..10].copy_from_slice(&h.to_be_bytes());
            rec[10] = ((off >> 40) & 0xFF) as u8;
            rec[11] = ((off >> 32) & 0xFF) as u8;
            rec[12] = ((off >> 24) & 0xFF) as u8;
            rec[13] = ((off >> 16) & 0xFF) as u8;
            rec[14] = ((off >> 8) & 0xFF) as u8;
            rec[15] = (off & 0xFF) as u8;
            self.ext2id.push(Record::new(rec))?;

            ext_bytes2id.insert(bytes, off);
            Ok(off)
        }
    }

    fn encode_node_token<'a, W: Write, E: ExtStore<'a>>(
        &mut self,
        tok: Token<'a>,
        ext_bytes2id: &mut E,
        writer: &mut W,
        ext_writer: &mut ExternalWriter,
    ) -> Result<Record<9>> {
        match tok {
            Token::Identifier(s) => {
                if !NodeName::is_valid_unquoted_string(s) {
                    return Err(DatabaseError::InvalidNodeFormat(
                        crate::storage::page::PageId::unassigned(),
                        format!(
                            "Unquoted string node name '{}' must match [A-Za-z][A-Za-z_0-9]*",
                            s
                        ),
                    ));
                }
                let s_bytes = s.as_bytes();
                if Value::str_fits_inline(s_bytes) {
                    let mut b = [0u8; 9];
                    b[0] = ValueDiskType::StrInl as u8;
                    b[1..1 + s_bytes.len()].copy_from_slice(s_bytes);
                    Ok(Record::new(b))
                } else {
                    let off = self.intern_ext_bytes(
                        Cow::Borrowed(s_bytes),
                        ext_bytes2id,
                        writer,
                        ext_writer,
                    )?;
                    Ok(Value::encode_str_ext(s_bytes, off))
                }
            }
            Token::StringLiteral(s) => {
                if Value::str_fits_inline(s.as_bytes()) {
                    let mut b = [0u8; 9];
                    b[0] = ValueDiskType::StrInl as u8;
                    b[1..1 + s.len()].copy_from_slice(s.as_bytes());
                    Ok(Record::new(b))
                } else {
                    let prefix = ext_prefix(s.as_bytes());
                    let off = self.intern_ext_bytes(
                        cow_str_to_bytes(s),
                        ext_bytes2id,
                        writer,
                        ext_writer,
                    )?;
                    Ok(Value::encode_str_ext(&prefix, off))
                }
            }
            Token::NodeNum(id) => Ok(Value::encode_uint64(id)),
            Token::HexId(hex_str) => {
                let node_name = NodeName::hex_from_str(hex_str)?;
                node_name.to_record(|bytes| {
                    self.intern_ext_bytes(
                        Cow::Owned(bytes.to_vec()),
                        ext_bytes2id,
                        writer,
                        ext_writer,
                    )
                })
            }
            Token::Uuid(uuid_str) => {
                let node_name = NodeName::uuid_from_str(uuid_str)?;
                node_name.to_record(|bytes| {
                    self.intern_ext_bytes(
                        Cow::Owned(bytes.to_vec()),
                        ext_bytes2id,
                        writer,
                        ext_writer,
                    )
                })
            }
            Token::Invalid(msg) => {
                // Single-character tokens are stray characters; escape them so invisible
                // ones (a BOM, control characters) show up in the warning.
                let mut chars = msg.chars();
                let msg = match (chars.next(), chars.next()) {
                    (Some(c), None) => {
                        format!("Unexpected character {c:?} where a node name was expected")
                    }
                    _ => msg,
                };
                Err(DatabaseError::InvalidNodeFormat(
                    crate::storage::page::PageId::unassigned(),
                    msg,
                ))
            }
            other => Err(DatabaseError::InvalidNodeFormat(
                crate::storage::page::PageId::unassigned(),
                format!("Invalid node identifier token: {:?}", other),
            )),
        }
    }

    /// Records a `(Entity, Key, Value)` tuple that lost to a later value for the same
    /// (entity, key). Only tensor values need follow-up: their tensor slot must be freed.
    fn note_discarded_property(&mut self, rec: &[u8; 19], is_edge: bool) {
        let value = Record::new(rec[10..19].try_into().unwrap());
        if let Some((ty, slot_id)) = Value::decode_tensor_record(&value) {
            let key_id = u32::from_be_bytes(rec[6..10].try_into().unwrap());
            self.discarded_tensor_slots
                .entry((key_id, ty, is_edge))
                .or_default()
                .push(slot_id);
        }
    }

    /// Records a line error and skips the rest of the line.
    fn reject_line(&mut self, line: usize, msg: String, lexer: &mut Lexer<'_>) {
        self.record_parse_error(line, msg);
        lexer.skip_to_endline();
    }

    fn record_parse_error(&mut self, line: usize, msg: impl Into<String>) {
        let msg = msg.into();
        eprintln!("Warning: line {}: {}", line, msg);
        self.parsing_errors += 1;
        self.error_messages.push(format!("Line {}: {}", line, msg));
    }

    #[allow(clippy::too_many_arguments)]
    fn parse_quad_model_chunk<'a, W: Write, E: ExtStore<'a>>(
        &mut self,
        input_text: &'a str,
        start_line: usize,
        ext_bytes2id: &mut E,
        edge_props_buf: &mut Vec<[u8; 19]>,
        writer: &mut W,
        ext_writer: &mut ExternalWriter,
    ) -> Result<usize> {
        let mut lexer = Lexer::new_at_line(input_text, start_line);

        while let Some(tok) = lexer.next_token() {
            if tok == Token::Endline {
                continue;
            }
            let line = lexer.current_line();

            // Line starts with first node identifier
            let first_node_rec = match self.encode_node_token(tok, ext_bytes2id, writer, ext_writer)
            {
                Ok(r) => r,
                Err(DatabaseError::InvalidNodeFormat(_, msg)) => {
                    self.record_parse_error(line, msg);
                    lexer.skip_to_endline();
                    continue;
                }
                Err(e) => return Err(e),
            };

            let next_tok = match lexer.next_token() {
                Some(t) => t,
                None => {
                    // Node with no labels or properties
                    self.get_or_create_node_id(first_node_rec)?;
                    break;
                }
            };

            if next_tok == Token::Endline {
                self.get_or_create_node_id(first_node_rec)?;
                continue;
            }

            // Check if edge line: first -> second :label [k:v]*
            if next_tok == Token::RArrow || next_tok == Token::LArrow {
                let is_right_arrow = next_tok == Token::RArrow;
                let second_tok = match lexer.next_token() {
                    Some(Token::Endline) => {
                        self.record_parse_error(line, "Expected target node after edge arrow");
                        continue;
                    }
                    Some(t) => t,
                    None => {
                        self.record_parse_error(line, "Unexpected EOF after edge arrow");
                        break;
                    }
                };

                let second_node_rec =
                    match self.encode_node_token(second_tok, ext_bytes2id, writer, ext_writer) {
                        Ok(r) => r,
                        Err(DatabaseError::InvalidNodeFormat(_, msg)) => {
                            self.record_parse_error(line, msg);
                            lexer.skip_to_endline();
                            continue;
                        }
                        Err(e) => return Err(e),
                    };

                // Expect colon
                match lexer.next_token() {
                    Some(Token::Colon) => {}
                    Some(Token::Endline) => {
                        self.record_parse_error(line, "Expected ':' and edge label");
                        continue;
                    }
                    None => {
                        self.record_parse_error(
                            line,
                            "Unexpected EOF: expected ':' and edge label",
                        );
                        break;
                    }
                    Some(other) => {
                        self.record_parse_error(
                            line,
                            format!("Expected ':' before edge label, found {:?}", other),
                        );
                        lexer.skip_to_endline();
                        continue;
                    }
                }

                // Expect edge label
                let label_name: Cow<'a, str> = match lexer.next_token() {
                    Some(Token::Identifier(s)) => Cow::Borrowed(s),
                    Some(Token::StringLiteral(s)) => s,
                    Some(Token::Endline) => {
                        self.record_parse_error(line, "Expected edge label after ':'");
                        continue;
                    }
                    None => {
                        self.record_parse_error(
                            line,
                            "Unexpected EOF: expected edge label after ':'",
                        );
                        break;
                    }
                    Some(other) => {
                        self.record_parse_error(
                            line,
                            format!("Expected edge label after ':', found {:?}", other),
                        );
                        lexer.skip_to_endline();
                        continue;
                    }
                };

                if !self.label_name_ok(line, &label_name, &mut lexer) {
                    continue;
                }

                let (from_id, to_id) = if is_right_arrow {
                    (
                        self.get_or_create_node_id(first_node_rec)?,
                        self.get_or_create_node_id(second_node_rec)?,
                    )
                } else {
                    (
                        self.get_or_create_node_id(second_node_rec)?,
                        self.get_or_create_node_id(first_node_rec)?,
                    )
                };

                let edge_id = self.edge_count;
                self.edge_count += 1;

                let label_id = self.get_or_create_label(&label_name);

                // Store initial edge stream in Edge(6) + From(6) + To(6) + Label(4) order so
                // edge_from_to_label is already strictly sorted by monotonic EdgeId.
                let mut eftl = [0u8; 22];
                eftl[0] = ((edge_id >> 40) & 0xFF) as u8;
                eftl[1] = ((edge_id >> 32) & 0xFF) as u8;
                eftl[2] = ((edge_id >> 24) & 0xFF) as u8;
                eftl[3] = ((edge_id >> 16) & 0xFF) as u8;
                eftl[4] = ((edge_id >> 8) & 0xFF) as u8;
                eftl[5] = (edge_id & 0xFF) as u8;

                eftl[6] = ((from_id >> 40) & 0xFF) as u8;
                eftl[7] = ((from_id >> 32) & 0xFF) as u8;
                eftl[8] = ((from_id >> 24) & 0xFF) as u8;
                eftl[9] = ((from_id >> 16) & 0xFF) as u8;
                eftl[10] = ((from_id >> 8) & 0xFF) as u8;
                eftl[11] = (from_id & 0xFF) as u8;

                eftl[12] = ((to_id >> 40) & 0xFF) as u8;
                eftl[13] = ((to_id >> 32) & 0xFF) as u8;
                eftl[14] = ((to_id >> 24) & 0xFF) as u8;
                eftl[15] = ((to_id >> 16) & 0xFF) as u8;
                eftl[16] = ((to_id >> 8) & 0xFF) as u8;
                eftl[17] = (to_id & 0xFF) as u8;

                eftl[18..22].copy_from_slice(&label_id.to_be_bytes());

                self.from_to_label_edge.push(Record::new(eftl))?;

                // Read edge properties (sorted & deduped per edge so edge_key_value is pre-sorted)
                self.parse_properties_for_edge(
                    line,
                    edge_id,
                    &mut lexer,
                    ext_bytes2id,
                    edge_props_buf,
                    writer,
                    ext_writer,
                )?;
            } else {
                // Node line: first :label* [k:v]*
                let node_id = self.get_or_create_node_id(first_node_rec)?;
                self.parse_labels_and_properties_for_node(
                    line,
                    node_id,
                    next_tok,
                    &mut lexer,
                    ext_bytes2id,
                    writer,
                    ext_writer,
                )?;
            }
        }

        Ok(lexer.current_line())
    }

    #[allow(clippy::too_many_arguments)]
    fn parse_properties_for_edge<'a, W: Write, E: ExtStore<'a>>(
        &mut self,
        line: usize,
        edge_id: u64,
        lexer: &mut Lexer<'a>,
        ext_bytes2id: &mut E,
        edge_props_buf: &mut Vec<[u8; 19]>,
        writer: &mut W,
        ext_writer: &mut ExternalWriter,
    ) -> Result<()> {
        edge_props_buf.clear();
        while let Some(tok) = lexer.next_token() {
            match tok {
                Token::Endline => break,
                Token::Identifier(_) | Token::StringLiteral(_) => {
                    let key: Cow<'a, str> = match tok {
                        Token::Identifier(s) => Cow::Borrowed(s),
                        Token::StringLiteral(s) => s,
                        _ => unreachable!(),
                    };
                    match lexer.next_token() {
                        Some(Token::Colon) => {}
                        Some(Token::Endline) | None => {
                            self.record_parse_error(
                                line,
                                format!("Expected ':' after edge property key '{}'", key),
                            );
                            break;
                        }
                        Some(other) => {
                            self.record_parse_error(
                                line,
                                format!(
                                    "Expected ':' after edge property key '{}', found {:?}",
                                    key, other
                                ),
                            );
                            lexer.skip_to_endline();
                            break;
                        }
                    }

                    let val_tok = match lexer.next_token() {
                        Some(Token::Endline) | None => {
                            self.record_parse_error(
                                line,
                                format!("Expected value for edge property '{}'", key),
                            );
                            break;
                        }
                        Some(t) => t,
                    };

                    let Some((key_id, val_rec)) = self.encode_property_value(
                        line,
                        &key,
                        edge_id,
                        true,
                        val_tok,
                        lexer,
                        ext_bytes2id,
                        writer,
                        ext_writer,
                    )?
                    else {
                        break;
                    };

                    // edge_key_value: Edge(6) + Key(4) + Value(9)
                    let mut ekv = [0u8; 19];
                    ekv[0] = ((edge_id >> 40) & 0xFF) as u8;
                    ekv[1] = ((edge_id >> 32) & 0xFF) as u8;
                    ekv[2] = ((edge_id >> 24) & 0xFF) as u8;
                    ekv[3] = ((edge_id >> 16) & 0xFF) as u8;
                    ekv[4] = ((edge_id >> 8) & 0xFF) as u8;
                    ekv[5] = (edge_id & 0xFF) as u8;
                    ekv[6..10].copy_from_slice(&key_id.to_be_bytes());
                    ekv[10..19].copy_from_slice(val_rec.as_bytes());

                    edge_props_buf.push(ekv);
                }
                Token::Invalid(msg) => {
                    self.record_parse_error(line, msg);
                    lexer.skip_to_endline();
                    break;
                }
                other => {
                    self.record_parse_error(
                        line,
                        format!("Unexpected token {:?} in edge properties", other),
                    );
                    lexer.skip_to_endline();
                    break;
                }
            }
        }

        // A key repeated on the line is an upsert: the last value wins (stable sort by Key).
        if edge_props_buf.len() > 1 {
            edge_props_buf.sort_by(|a, b| a[6..10].cmp(&b[6..10]));
            let mut discarded = Vec::new();
            let mut write = 0usize;
            for i in 0..edge_props_buf.len() {
                if i + 1 < edge_props_buf.len()
                    && edge_props_buf[i][6..10] == edge_props_buf[i + 1][6..10]
                {
                    discarded.push(edge_props_buf[i]);
                    continue;
                }
                edge_props_buf[write] = edge_props_buf[i];
                write += 1;
            }
            edge_props_buf.truncate(write);
            for rec in &discarded {
                self.note_discarded_property(rec, true);
            }
        }
        for &ekv in edge_props_buf.iter() {
            self.edge_key_count += 1;
            self.edge_key_value.push(Record::new(ekv))?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn parse_labels_and_properties_for_node<'a, W: Write, E: ExtStore<'a>>(
        &mut self,
        line: usize,
        node_id: u64,
        mut current_tok: Token<'a>,
        lexer: &mut Lexer<'a>,
        ext_bytes2id: &mut E,
        writer: &mut W,
        ext_writer: &mut ExternalWriter,
    ) -> Result<()> {
        loop {
            match current_tok {
                Token::Endline => break,
                Token::Colon => {
                    // Expect label
                    match lexer.next_token() {
                        Some(Token::Identifier(lbl)) => {
                            if !self.label_name_ok(line, lbl, lexer) {
                                break;
                            }
                            let label_id = self.get_or_create_label(lbl);
                            self.node_label_count += 1;

                            let mut nl = [0u8; 10];
                            nl[0] = ((node_id >> 40) & 0xFF) as u8;
                            nl[1] = ((node_id >> 32) & 0xFF) as u8;
                            nl[2] = ((node_id >> 24) & 0xFF) as u8;
                            nl[3] = ((node_id >> 16) & 0xFF) as u8;
                            nl[4] = ((node_id >> 8) & 0xFF) as u8;
                            nl[5] = (node_id & 0xFF) as u8;
                            nl[6..10].copy_from_slice(&label_id.to_be_bytes());

                            self.node_label.push(Record::new(nl))?;
                        }
                        Some(Token::StringLiteral(lbl)) => {
                            if !self.label_name_ok(line, &lbl, lexer) {
                                break;
                            }
                            let label_id = self.get_or_create_label(&lbl);
                            self.node_label_count += 1;

                            let mut nl = [0u8; 10];
                            nl[0] = ((node_id >> 40) & 0xFF) as u8;
                            nl[1] = ((node_id >> 32) & 0xFF) as u8;
                            nl[2] = ((node_id >> 24) & 0xFF) as u8;
                            nl[3] = ((node_id >> 16) & 0xFF) as u8;
                            nl[4] = ((node_id >> 8) & 0xFF) as u8;
                            nl[5] = (node_id & 0xFF) as u8;
                            nl[6..10].copy_from_slice(&label_id.to_be_bytes());

                            self.node_label.push(Record::new(nl))?;
                        }
                        Some(Token::Endline) | None => {
                            self.record_parse_error(line, "Expected label name after ':'");
                            break;
                        }
                        Some(Token::Invalid(msg)) => {
                            self.record_parse_error(line, msg);
                            lexer.skip_to_endline();
                            break;
                        }
                        Some(other) => {
                            self.record_parse_error(
                                line,
                                format!("Expected label name after ':', found {:?}", other),
                            );
                            lexer.skip_to_endline();
                            break;
                        }
                    }
                }
                Token::Identifier(_) | Token::StringLiteral(_) => {
                    let key: Cow<'a, str> = match current_tok {
                        Token::Identifier(s) => Cow::Borrowed(s),
                        Token::StringLiteral(s) => s,
                        _ => unreachable!(),
                    };
                    // Expect colon
                    match lexer.next_token() {
                        Some(Token::Colon) => {}
                        Some(Token::Endline) | None => {
                            self.record_parse_error(
                                line,
                                format!("Expected ':' after property key '{}'", key),
                            );
                            break;
                        }
                        Some(Token::Invalid(msg)) => {
                            self.record_parse_error(line, msg);
                            lexer.skip_to_endline();
                            break;
                        }
                        Some(other) => {
                            self.record_parse_error(
                                line,
                                format!(
                                    "Expected ':' after property key '{}', found {:?}",
                                    key, other
                                ),
                            );
                            lexer.skip_to_endline();
                            break;
                        }
                    }

                    let val_tok = match lexer.next_token() {
                        Some(Token::Endline) | None => {
                            self.record_parse_error(
                                line,
                                format!("Expected value for property '{}'", key),
                            );
                            break;
                        }
                        Some(t) => t,
                    };

                    let Some((key_id, val_rec)) = self.encode_property_value(
                        line,
                        &key,
                        node_id,
                        false,
                        val_tok,
                        lexer,
                        ext_bytes2id,
                        writer,
                        ext_writer,
                    )?
                    else {
                        break;
                    };
                    self.node_key_count += 1;

                    // node_key_value: Node(6) + Key(4) + Value(9)
                    let mut nkv = [0u8; 19];
                    nkv[0] = ((node_id >> 40) & 0xFF) as u8;
                    nkv[1] = ((node_id >> 32) & 0xFF) as u8;
                    nkv[2] = ((node_id >> 24) & 0xFF) as u8;
                    nkv[3] = ((node_id >> 16) & 0xFF) as u8;
                    nkv[4] = ((node_id >> 8) & 0xFF) as u8;
                    nkv[5] = (node_id & 0xFF) as u8;
                    nkv[6..10].copy_from_slice(&key_id.to_be_bytes());
                    nkv[10..19].copy_from_slice(val_rec.as_bytes());

                    self.node_key_value.push(Record::new(nkv))?;
                }
                Token::Invalid(msg) => {
                    self.record_parse_error(line, msg);
                    lexer.skip_to_endline();
                    break;
                }
                other => {
                    self.record_parse_error(
                        line,
                        format!("Unexpected token {:?} in node definition", other),
                    );
                    lexer.skip_to_endline();
                    break;
                }
            }

            match lexer.next_token() {
                Some(t) => current_tok = t,
                None => break,
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_property_value<'a, W: Write, E: ExtStore<'a>>(
        &mut self,
        line: usize,
        key: &str,
        entity_id: u64,
        is_edge: bool,
        tok: Token<'a>,
        lexer: &mut Lexer<'a>,
        ext_bytes2id: &mut E,
        writer: &mut W,
        ext_writer: &mut ExternalWriter,
    ) -> Result<Option<(u32, Record<9>)>> {
        if !self.key2id.contains_key(key)
            && let Err(msg) = check_name_len("Property key", key)
        {
            self.record_parse_error(line, msg);
            lexer.skip_to_endline();
            return Ok(None);
        }

        // An unknown typed string is stored as a plain string, so the string form of a tensor
        // must be refused here or the vector would silently become text.
        if let Token::TypedString { datatype, .. } = tok
            && let Some(msg) = string_tensor_syntax_error(datatype)
        {
            self.reject_line(line, format!("{} for key '{}'", msg, key), lexer);
            return Ok(None);
        }

        // Tensor literals go to the spill files, laid out as extents later
        if let Token::Tensor(args) = tok {
            // Bad literals and too many types are line errors, like any other bad
            // value: the rest of the line is skipped and the import goes on.
            let tensor = match parse_tensor_args(args) {
                Ok(v) => v,
                Err(msg) => {
                    self.reject_line(
                        line,
                        format!("Invalid tensor literal for key '{}': {}", key, msg),
                        lexer,
                    );
                    return Ok(None);
                }
            };

            let key_id = self.get_or_create_key(key);
            let tensor = tensor.as_slice();
            let (ty, raw_bytes) = (tensor.tensor_type(), tensor.to_bytes());
            let (norm, h32) = (tensor.norm(), tensor.hash32());
            if let Err(msg) = self.tensor_types.find_or_add(key_id, ty) {
                self.reject_line(line, format!("Property key '{}': {}", key, msg), lexer);
                return Ok(None);
            }

            let tw = match self.tensor_writers.entry((key_id, ty, is_edge)) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    let dir = &self.graph_dir;
                    let paths =
                        tensor_spill_paths(dir, &self.output.db_file_path, key_id, ty, is_edge);
                    self.output.spill_files.extend(paths.iter().cloned());
                    e.insert(BulkTensorWriter::create(&self.vfs, &paths)?)
                }
            };
            let slot_id = tw.append(entity_id, &raw_bytes, norm)?;
            return Ok(Some((key_id, Value::encode_tensor(ty, h32, slot_id))));
        }

        // Validate and encode non-tensor value before registering the key
        let mut b = [0u8; 9];
        let val_rec = match tok {
            Token::Integer(v) => {
                b[0] = ValueDiskType::Integer as u8;
                b[1..9].copy_from_slice(&Value::encode_sortable_i64(v));
                Record::new(b)
            }
            Token::Double(v) => {
                b[0] = ValueDiskType::Double as u8;
                b[1..9].copy_from_slice(&Value::encode_sortable_f64(v));
                Record::new(b)
            }
            Token::Bool(v) => {
                b[0] = ValueDiskType::Bool as u8;
                b[1] = if v { 1 } else { 0 };
                Record::new(b)
            }
            Token::Null => {
                b[0] = ValueDiskType::Invalid as u8;
                Record::new(b)
            }
            Token::StringLiteral(s) => {
                if Value::str_fits_inline(s.as_bytes()) {
                    b[0] = ValueDiskType::StrInl as u8;
                    b[1..1 + s.len()].copy_from_slice(s.as_bytes());
                    Record::new(b)
                } else {
                    let prefix = ext_prefix(s.as_bytes());
                    let offset = self.intern_ext_bytes(
                        cow_str_to_bytes(s),
                        ext_bytes2id,
                        writer,
                        ext_writer,
                    )?;
                    Value::encode_str_ext(&prefix, offset)
                }
            }
            Token::TypedString { datatype, value } => {
                if let Some(res) = Decimal::parse_typed(datatype, &value) {
                    match res {
                        Ok(d) => {
                            b[0] = ValueDiskType::Decimal as u8;
                            b[1..9].copy_from_slice(&Value::encode_sortable_i64(d.units()));
                            Record::new(b)
                        }
                        Err(msg) => {
                            self.record_parse_error(
                                line,
                                format!("Invalid {} literal '{}': {}", datatype, value, msg),
                            );
                            lexer.skip_to_endline();
                            return Ok(None);
                        }
                    }
                } else if let Some(res) = DateTime::parse_typed(datatype, &value) {
                    match res {
                        Ok(dt) => {
                            b[0] = ValueDiskType::DateTime as u8;
                            b[1..9].copy_from_slice(&dt.to_bytes());
                            Record::new(b)
                        }
                        Err(msg) => {
                            self.record_parse_error(
                                line,
                                format!("Invalid {} literal '{}': {}", datatype, value, msg),
                            );
                            lexer.skip_to_endline();
                            return Ok(None);
                        }
                    }
                } else {
                    // Fall back to external string for arbitrary datatypes
                    let prefix_bytes = value.as_bytes();
                    let p0 = prefix_bytes.first().copied().unwrap_or(0);
                    let p1 = prefix_bytes.get(1).copied().unwrap_or(0);
                    let offset = self.intern_ext_bytes(
                        cow_str_to_bytes(value),
                        ext_bytes2id,
                        writer,
                        ext_writer,
                    )?;
                    Value::encode_str_ext(&[p0, p1], offset)
                }
            }
            Token::LBracket => match parse_list_value(lexer, 0) {
                Ok(elems) => {
                    let encoded = Value::encode_list_bytes(&elems);
                    let offset = self.intern_ext_bytes(
                        Cow::Owned(encoded),
                        ext_bytes2id,
                        writer,
                        ext_writer,
                    )?;
                    Value::encode_list_ext(offset)
                }
                Err(err) => {
                    self.record_parse_error(
                        line,
                        format!("Invalid list value for property '{}': {}", key, err.reason),
                    );
                    if !err.hit_endline {
                        lexer.skip_to_endline();
                    }
                    return Ok(None);
                }
            },
            Token::LBrace => match parse_dict_value(lexer, 0) {
                Ok(map) => {
                    let encoded = Value::encode_dict_bytes(&map);
                    let offset = self.intern_ext_bytes(
                        Cow::Owned(encoded),
                        ext_bytes2id,
                        writer,
                        ext_writer,
                    )?;
                    Value::encode_dict_ext(offset)
                }
                Err(err) => {
                    self.record_parse_error(
                        line,
                        format!("Invalid dict value for property '{}': {}", key, err.reason),
                    );
                    if !err.hit_endline {
                        lexer.skip_to_endline();
                    }
                    return Ok(None);
                }
            },
            Token::Identifier(s) => {
                self.record_parse_error(
                    line,
                    format!(
                        "Expected quoted string or literal value for property '{}', found unquoted identifier '{}'",
                        key, s
                    ),
                );
                lexer.skip_to_endline();
                return Ok(None);
            }
            Token::HexId(s) => {
                self.record_parse_error(
                    line,
                    format!(
                        "Expected quoted string or literal value for property '{}', found bare hex literal '{}'",
                        key, s
                    ),
                );
                lexer.skip_to_endline();
                return Ok(None);
            }
            Token::Uuid(s) => {
                self.record_parse_error(
                    line,
                    format!(
                        "Expected quoted string or literal value for property '{}', found bare UUID '{}'",
                        key, s
                    ),
                );
                lexer.skip_to_endline();
                return Ok(None);
            }
            Token::Invalid(msg) => {
                self.record_parse_error(
                    line,
                    format!("Invalid value for property '{}': {}", key, msg),
                );
                lexer.skip_to_endline();
                return Ok(None);
            }
            Token::Endline => {
                self.record_parse_error(
                    line,
                    format!("Expected value for property '{}', found end of line", key),
                );
                return Ok(None);
            }
            other => {
                self.record_parse_error(
                    line,
                    format!("Invalid value token {:?} for property '{}'", other, key),
                );
                lexer.skip_to_endline();
                return Ok(None);
            }
        };

        let key_id = self.get_or_create_key(key);
        Ok(Some((key_id, val_rec)))
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_catalog(
        &self,
        db_file: &DbFile,
        bpt_node_name: u32,
        bpt_name_node: u32,
        bpt_node_label: u32,
        bpt_label_node: u32,
        bpt_node_key_value: u32,
        bpt_key_value_node: u32,
        bpt_edge_key_value: u32,
        bpt_key_value_edge: u32,
        bpt_edge_from_to_label: u32,
        bpt_from_to_label_edge: u32,
        bpt_to_label_from_edge: u32,
        bpt_label_from_to_edge: u32,
        bpt_label_to_from_edge: u32,
        bpt_ext2id: u32,
        first_str_page: u32,
        last_str_page: u32,
        node_label_counts: HashMap<u32, u64>,
        edge_label_counts: HashMap<u32, u64>,
        node_key_counts: HashMap<u32, u64>,
        edge_key_counts: HashMap<u32, u64>,
        mut next_free_page: u32,
    ) -> Result<()> {
        let mut page0 = [0u8; PAGE_SIZE];

        // Magic number & versions
        page0[0..8].copy_from_slice(&MAGIC_NUMBER);
        CURRENT_FORMAT_VERSION.write_page0(&mut page0);

        // B+Trees root page IDs
        write_u32(&mut page0, OFFSET_BPT_NODE_NAME, bpt_node_name);
        write_u32(&mut page0, OFFSET_BPT_NAME_NODE, bpt_name_node);
        write_u32(&mut page0, OFFSET_BPT_NODE_LABEL, bpt_node_label);
        write_u32(&mut page0, OFFSET_BPT_LABEL_NODE, bpt_label_node);
        write_u32(&mut page0, OFFSET_BPT_NODE_KEY_VALUE, bpt_node_key_value);
        write_u32(&mut page0, OFFSET_BPT_KEY_VALUE_NODE, bpt_key_value_node);
        write_u32(&mut page0, OFFSET_BPT_EDGE_KEY_VALUE, bpt_edge_key_value);
        write_u32(&mut page0, OFFSET_BPT_KEY_VALUE_EDGE, bpt_key_value_edge);
        write_u32(
            &mut page0,
            OFFSET_BPT_EDGE_FROM_TO_LABEL,
            bpt_edge_from_to_label,
        );
        write_u32(
            &mut page0,
            OFFSET_BPT_FROM_TO_LABEL_EDGE,
            bpt_from_to_label_edge,
        );
        write_u32(
            &mut page0,
            OFFSET_BPT_TO_LABEL_FROM_EDGE,
            bpt_to_label_from_edge,
        );
        write_u32(
            &mut page0,
            OFFSET_BPT_LABEL_FROM_TO_EDGE,
            bpt_label_from_to_edge,
        );
        write_u32(
            &mut page0,
            OFFSET_BPT_LABEL_TO_FROM_EDGE,
            bpt_label_to_from_edge,
        );
        write_u32(&mut page0, OFFSET_BPT_EXT2ID, bpt_ext2id);

        // String blocks & GC
        write_u32(&mut page0, OFFSET_FIRST_STR_PAGE, first_str_page);
        write_u32(&mut page0, OFFSET_LAST_STR_PAGE, last_str_page);
        write_u32(&mut page0, OFFSET_GC_PAGE, 0);

        // Counters
        write_u64(&mut page0, OFFSET_NODE_COUNT, self.node_count);
        write_u64(&mut page0, OFFSET_EDGE_COUNT, self.edge_count);
        write_u64(&mut page0, OFFSET_NODE_LABEL_COUNT, self.node_label_count);
        write_u64(&mut page0, OFFSET_NODE_KEY_COUNT, self.node_key_count);
        write_u64(&mut page0, OFFSET_EDGE_KEY_COUNT, self.edge_key_count);
        write_u64(&mut page0, OFFSET_DELETED_NODES, 0);
        write_u64(&mut page0, OFFSET_DELETED_EDGES, 0);

        // Serialize dictionary stats entries
        let mut current_offset = OFFSET_START_STATS;
        let mut current_buf = page0;
        let mut continuation_pages = Vec::new();

        let mut write_dict_entry = |buf: &mut [u8; PAGE_SIZE],
                                    stat_type: StatType,
                                    name: &str,
                                    id: u32,
                                    n_count: u64,
                                    e_count: u64,
                                    cur_off: &mut usize|
         -> Result<()> {
            let name_bytes = name.as_bytes();
            let item_size = 1 + 2 + name_bytes.len() + 4 + 8 + 8;

            if *cur_off + item_size > OFFSET_NEXT_CATALOG_PAGE {
                let next_page_num = next_free_page;
                next_free_page += 1;
                buf[*cur_off] = StatType::PageEnd as u8;
                write_u32(buf, OFFSET_NEXT_CATALOG_PAGE, next_page_num);
                continuation_pages.push(*buf);

                *buf = [0u8; PAGE_SIZE];
                *cur_off = 0;
            }

            buf[*cur_off] = stat_type as u8;
            let len_u16 = name_bytes.len() as u16;
            buf[*cur_off + 1..*cur_off + 3].copy_from_slice(&len_u16.to_le_bytes());
            buf[*cur_off + 3..*cur_off + 3 + name_bytes.len()].copy_from_slice(name_bytes);

            let id_offset = *cur_off + 3 + name_bytes.len();
            write_u32(buf, id_offset, id);
            write_u64(buf, id_offset + 4, n_count);
            write_u64(buf, id_offset + 12, e_count);

            *cur_off += item_size;
            Ok(())
        };

        // Write labels
        for (i, name) in self.labels_vec.iter().enumerate() {
            let id = i as u32;
            let n_count = node_label_counts.get(&id).copied().unwrap_or(0);
            let e_count = edge_label_counts.get(&id).copied().unwrap_or(0);
            write_dict_entry(
                &mut current_buf,
                StatType::Label,
                name,
                id,
                n_count,
                e_count,
                &mut current_offset,
            )?;
        }

        // Write keys
        for (i, name) in self.keys_vec.iter().enumerate() {
            let id = i as u32;
            let n_count = node_key_counts.get(&id).copied().unwrap_or(0);
            let e_count = edge_key_counts.get(&id).copied().unwrap_or(0);
            write_dict_entry(
                &mut current_buf,
                StatType::Key,
                name,
                id,
                n_count,
                e_count,
                &mut current_offset,
            )?;
        }

        // Write tensor type entries sorted by (key_id, type)
        for meta in self.tensor_types.values() {
            let entry = meta.encode();
            if current_offset + entry.len() > OFFSET_NEXT_CATALOG_PAGE {
                let next_page_num = next_free_page;
                next_free_page += 1;
                current_buf[current_offset] = StatType::PageEnd as u8;
                write_u32(&mut current_buf, OFFSET_NEXT_CATALOG_PAGE, next_page_num);
                continuation_pages.push(current_buf);
                current_buf = [0u8; PAGE_SIZE];
                current_offset = 0;
            }
            current_buf[current_offset..current_offset + entry.len()].copy_from_slice(&entry);
            current_offset += entry.len();
        }

        // Finalize last page
        if current_offset < OFFSET_NEXT_CATALOG_PAGE {
            current_buf[current_offset] = StatType::PageEnd as u8;
        }
        write_u32(&mut current_buf, OFFSET_NEXT_CATALOG_PAGE, 0);

        if continuation_pages.is_empty() {
            // Only Page 0 was needed
            db_file.write_all_at(&current_buf, 0)?;
        } else {
            // Write Page 0
            db_file.write_all_at(&continuation_pages[0], 0)?;

            // Append continuation pages at the end of the file
            let mut end_offset = db_file.len()?;
            for page in &continuation_pages[1..] {
                db_file.write_all_at(page, end_offset)?;
                end_offset += page.len() as u64;
            }
            db_file.write_all_at(&current_buf, end_offset)?;
        }

        db_file.sync_all()?;
        Ok(())
    }
}

const MAX_PARSE_DEPTH: usize = 256;

struct ParseValueError {
    hit_endline: bool,
    reason: String,
}

impl ParseValueError {
    fn new(hit_endline: bool, reason: impl Into<String>) -> Self {
        Self {
            hit_endline,
            reason: reason.into(),
        }
    }
}

fn parse_nested_value(
    tok: Token<'_>,
    lexer: &mut Lexer<'_>,
    depth: usize,
) -> std::result::Result<Value, ParseValueError> {
    if depth > MAX_PARSE_DEPTH {
        return Err(ParseValueError::new(
            false,
            "maximum nesting depth exceeded",
        ));
    }
    match tok {
        Token::Integer(v) => Ok(Value::Int(v)),
        Token::Double(v) => Ok(Value::Double(v)),
        Token::Bool(v) => Ok(Value::Bool(v)),
        Token::Null => Ok(Value::Null),
        Token::StringLiteral(s) => Ok(Value::string(&s)),
        Token::TypedString { datatype, value } => {
            if let Some(res) = Decimal::parse_typed(datatype, &value) {
                match res {
                    Ok(d) => Ok(Value::Decimal(d)),
                    Err(msg) => Err(ParseValueError::new(
                        false,
                        format!("invalid {} literal '{}': {}", datatype, value, msg),
                    )),
                }
            } else if let Some(res) = DateTime::parse_typed(datatype, &value) {
                match res {
                    Ok(dt) => Ok(Value::DateTime(dt)),
                    Err(msg) => Err(ParseValueError::new(
                        false,
                        format!("invalid {} literal '{}': {}", datatype, value, msg),
                    )),
                }
            } else if let Some(msg) = string_tensor_syntax_error(datatype) {
                Err(ParseValueError::new(false, msg))
            } else {
                Ok(Value::string(&value))
            }
        }
        Token::Tensor(args) => parse_tensor_args(args)
            .map(Value::Tensor)
            .map_err(|msg| ParseValueError::new(false, format!("invalid tensor literal: {}", msg))),
        Token::LBracket => Ok(Value::List(parse_list_value(lexer, depth + 1)?)),
        Token::LBrace => Ok(Value::Dict(parse_dict_value(lexer, depth + 1)?)),
        Token::Identifier(s) => Err(ParseValueError::new(
            false,
            format!(
                "expected quoted string or literal value, found unquoted identifier '{}'",
                s
            ),
        )),
        Token::HexId(s) => Err(ParseValueError::new(
            false,
            format!(
                "expected quoted string or literal value, found bare hex literal '{}'",
                s
            ),
        )),
        Token::Uuid(s) => Err(ParseValueError::new(
            false,
            format!(
                "expected quoted string or literal value, found bare UUID '{}'",
                s
            ),
        )),
        Token::Invalid(msg) => Err(ParseValueError::new(false, msg)),
        Token::Endline => Err(ParseValueError::new(true, "unexpected end of line")),
        other => Err(ParseValueError::new(
            false,
            format!("unexpected token {:?}", other),
        )),
    }
}

fn parse_list_value(
    lexer: &mut Lexer<'_>,
    depth: usize,
) -> std::result::Result<Vec<Value>, ParseValueError> {
    if depth > MAX_PARSE_DEPTH {
        return Err(ParseValueError::new(
            false,
            "maximum nesting depth exceeded",
        ));
    }
    let mut elems = Vec::new();
    let mut tok = match lexer.next_token() {
        Some(Token::RBracket) => return Ok(elems),
        Some(Token::Endline) | None => {
            return Err(ParseValueError::new(
                true,
                "unterminated list (expected ']')",
            ));
        }
        Some(t) => t,
    };

    loop {
        elems.push(parse_nested_value(tok, lexer, depth)?);
        match lexer.next_token() {
            Some(Token::Comma) => {
                tok = match lexer.next_token() {
                    Some(Token::Endline) | None => {
                        return Err(ParseValueError::new(
                            true,
                            "unexpected end of line after ',' in list",
                        ));
                    }
                    Some(t) => t,
                };
            }
            Some(Token::RBracket) => return Ok(elems),
            Some(Token::Endline) | None => {
                return Err(ParseValueError::new(
                    true,
                    "unterminated list (expected ']')",
                ));
            }
            Some(other) => {
                return Err(ParseValueError::new(
                    false,
                    format!("expected ',' or ']' in list, found {:?}", other),
                ));
            }
        }
    }
}

fn parse_dict_value(
    lexer: &mut Lexer<'_>,
    depth: usize,
) -> std::result::Result<BTreeMap<String, Value>, ParseValueError> {
    if depth > MAX_PARSE_DEPTH {
        return Err(ParseValueError::new(
            false,
            "maximum nesting depth exceeded",
        ));
    }
    let mut map = BTreeMap::new();
    let mut key_tok = match lexer.next_token() {
        Some(Token::RBrace) => return Ok(map),
        Some(Token::Endline) | None => {
            return Err(ParseValueError::new(
                true,
                "unterminated dict (expected '}')",
            ));
        }
        Some(t) => t,
    };

    loop {
        let key = match key_tok {
            Token::StringLiteral(k) => k.into_owned(),
            Token::Identifier(k) => k.to_string(),
            Token::Endline => {
                return Err(ParseValueError::new(true, "unexpected end of line in dict"));
            }
            other => {
                return Err(ParseValueError::new(
                    false,
                    format!("expected dict key, found {:?}", other),
                ));
            }
        };

        match lexer.next_token() {
            Some(Token::Colon) => {}
            Some(Token::Endline) | None => {
                return Err(ParseValueError::new(
                    true,
                    format!("expected ':' after dict key '{}'", key),
                ));
            }
            Some(other) => {
                return Err(ParseValueError::new(
                    false,
                    format!("expected ':' after dict key '{}', found {:?}", key, other),
                ));
            }
        }

        let val_tok = match lexer.next_token() {
            Some(Token::Endline) | None => {
                return Err(ParseValueError::new(
                    true,
                    format!("expected value for dict key '{}'", key),
                ));
            }
            Some(t) => t,
        };
        let val = parse_nested_value(val_tok, lexer, depth)?;
        map.insert(key, val);

        match lexer.next_token() {
            Some(Token::Comma) => {
                key_tok = match lexer.next_token() {
                    Some(Token::Endline) | None => {
                        return Err(ParseValueError::new(
                            true,
                            "unexpected end of line after ',' in dict",
                        ));
                    }
                    Some(t) => t,
                };
            }
            Some(Token::RBrace) => return Ok(map),
            Some(Token::Endline) | None => {
                return Err(ParseValueError::new(
                    true,
                    "unterminated dict (expected '}')",
                ));
            }
            Some(other) => {
                return Err(ParseValueError::new(
                    false,
                    format!("expected ',' or '}}' in dict, found {:?}", other),
                ));
            }
        }
    }
}

#[cfg(test)]
mod durability_tests {
    use super::*;
    use crate::storage::vfs::tests::OS_DIR_SYNCS;

    /// S11: an import syncs its files and directories before reporting success: the database
    /// file's parent folder and the parent of every folder it created.
    #[test]
    fn import_syncs_new_folders() {
        let tmp = tempfile::TempDir::new().unwrap();
        let db_file = tmp.path().join("a").join("b").join("my_graph.db");
        OS_DIR_SYNCS.with(|d| d.borrow_mut().clear());
        let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
        importer
            .import_from_str("N1 :N v:1 e:tensor([1.0, 2.0])\nN1 -> N1 :E\n", &db_file)
            .unwrap();
        let synced = OS_DIR_SYNCS.with(|d| d.borrow().clone());
        for dir in [
            tmp.path().join("a").join("b"),
            tmp.path().join("a"),
            tmp.path().to_path_buf(),
        ] {
            assert!(
                synced.contains(&dir),
                "{} not synced: {synced:?}",
                dir.display()
            );
        }
    }
}
