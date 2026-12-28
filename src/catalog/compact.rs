//! Binary-level single-file database compaction / defragmentation.
//!
//! After heavy `INSERT`, `SET`, and `DELETE` workloads, a `.db` file accumulates:
//! - split, half-full, non-adjacent B+Tree leaves (hurting sequential scan locality),
//! - unreferenced external data blobs (strings, lists, dicts) in the append-only string chain,
//! - free-list pages (`OFFSET_GC_PAGE`) that keep file size inflated,
//! - free slots and free extents in tensor stores, and
//! - fragmented secondary indexes (`TextIndex` and `Bm25Index` trie/postings/blocks/stats).
//!
//! [`compact_catalog_to_file`] regenerates a brand-new single `.db` file directly from the
//! binary structures of an open [`GraphCatalog`] (no `.qm` text round-trip):
//! 1. **External data pages** are rewritten sequentially from Page 1, deduplicating identical
//!    blobs and garbage-collecting all unreferenced blobs.
//! 2. **All 14 core B+Trees** are bottom-up bulk-loaded (`bulk_load_fallible` / `DiskVector`)
//!    so every tree's leaves are 100%-packed, prefix-compressed, and stored on strictly
//!    adjacent ascending page numbers. The 7 trees with no external/tensor references
//!    (`node_label`, `label_node`, and all 5 edge trees) stream directly with O(1) RAM.
//! 3. **Tensor extents** are rewritten contiguously with zero free slots and zero free extents.
//! 4. **All secondary indexes** (`TextTrie` and `Bm25`, both `"bpt"` and `"blocks"` backends,
//!    preserving all config options including stemmers) are bulk-rebuilt onto contiguous pages
//!    with tight `term_stats` upper bounds; any placeholder index metadata is preserved.
//! 5. **Entity IDs** (`NodeId`, `EdgeId`, `LabelId`, `KeyId`, plus `deleted_nodes` and
//!    `deleted_edges`) are preserved verbatim so fixed edge IDs (`_e<id>`) and external
//!    references stay valid and future inserts never collide.

use std::collections::HashMap;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::catalog::graph_catalog::GraphCatalog;
use crate::catalog::header::*;
use crate::catalog::ids::KeyId;
use crate::catalog::import::disk_vector::DiskVector;
use crate::catalog::import::external_writer::ExternalWriter;
use crate::catalog::import::importer::{
    BulkTensorWriter, DbFileWriter, tensor_spill_paths, write_tensor_extents,
};
use crate::catalog::stats::{IndexKind, SecondaryIndexMeta, StatType, TensorTypes};
use crate::catalog::strings::hash64;
use crate::catalog::tensor::TensorType;
use crate::catalog::value::{Value, ValueDiskType};
use crate::error::{DatabaseError, Result};
use crate::platform::time::Instant;
use crate::storage::bplus_tree::Record;
use crate::storage::bplus_tree::bulk_load::{
    DictCountStat, NoStat, StatsProcessor, bulk_load_fallible,
};
use crate::storage::buffer_manager::{BufferManager, DEFAULT_EMBEDDED_BUFFER_POOL_BYTES};
use crate::storage::page::PAGE_SIZE;
use crate::storage::sparse_search::Bm25Config;
use crate::storage::text_search::TextIndexConfig;
use crate::storage::vfs::{DbFile, OpenMode, Vfs};

/// Configuration options for database compaction.
#[derive(Debug, Clone)]
pub struct CompactConfig {
    /// Directory for temporary sort spillover files (`DiskVector`). `None` uses in-memory vectors.
    pub temp_dir: Option<PathBuf>,
    /// Memory threshold in tuples per `DiskVector` before spilling to disk.
    pub mem_limit_tuples: usize,
    /// Buffer pool size in bytes used when rebuilding secondary indexes on the compacted file.
    pub buffer_pool_bytes: usize,
    /// Run full structural `check_integrity()` on the compacted file before completing.
    pub verify: bool,
}

impl Default for CompactConfig {
    fn default() -> Self {
        Self {
            temp_dir: None,
            mem_limit_tuples: 2_000_000,
            buffer_pool_bytes: DEFAULT_EMBEDDED_BUFFER_POOL_BYTES,
            verify: false,
        }
    }
}

impl CompactConfig {
    pub fn with_temp_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.temp_dir = Some(dir.into());
        self
    }

    pub fn with_mem_limit_tuples(mut self, tuples: usize) -> Self {
        self.mem_limit_tuples = tuples;
        self
    }

    pub fn with_buffer_pool_bytes(mut self, bytes: usize) -> Self {
        self.buffer_pool_bytes = bytes;
        self
    }

    pub fn with_verify(mut self, verify: bool) -> Self {
        self.verify = verify;
        self
    }
}

/// Statistics reported after compacting a database file.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CompactSummary {
    pub pages_before: u32,
    pub pages_after: u32,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub free_pages_reclaimed: u32,
    pub node_count: u64,
    pub edge_count: u64,
    pub secondary_indexes_rebuilt: usize,
    pub elapsed_secs: f64,
}

#[derive(Default)]
struct CountStat {
    count: u64,
}

impl<const N: usize> StatsProcessor<N> for &mut CountStat {
    #[inline]
    fn process_tuple(&mut self, _tuple: &Record<N>) {
        self.count += 1;
    }
}

/// Removes temporary spill files (and optionally an incomplete output file) on error/drop.
struct CleanupGuard<'a> {
    vfs: &'a Vfs,
    spill_files: Vec<PathBuf>,
    output_file: Option<PathBuf>,
}

impl<'a> CleanupGuard<'a> {
    fn new(vfs: &'a Vfs, output_file: PathBuf) -> Self {
        Self {
            vfs,
            spill_files: Vec::new(),
            output_file: Some(output_file),
        }
    }

    fn cleanup_spills(&mut self) {
        for p in self.spill_files.drain(..) {
            let _ = self.vfs.remove_file(&p);
        }
    }

    fn keep_output(&mut self) {
        self.output_file = None;
    }
}

impl Drop for CleanupGuard<'_> {
    fn drop(&mut self) {
        self.cleanup_spills();
        if let Some(p) = self.output_file.take() {
            let _ = self.vfs.remove_file(&p);
        }
    }
}

/// Rewrites external data blobs and tensor slots while streaming source records.
struct ValueRewriter<'a, 'g> {
    src: &'a GraphCatalog,
    vfs: &'a Vfs,
    parent_dir: &'a Path,
    dst_path: &'a Path,
    cleanup: &'g mut CleanupGuard<'a>,
    external_writer: ExternalWriter,
    /// `old_offset -> new_offset` cache for already-migrated external blobs.
    ext_remap: HashMap<u64, u64>,
    /// `raw_bytes -> new_offset` deduplication table for newly written external blobs.
    ext_dedup: HashMap<Box<[u8]>, u64>,
    ext2id_vec: DiskVector<16>,
    /// Live tensor writers keyed by `(key_id, ty, is_edge)`.
    tensor_writers: HashMap<(u32, TensorType, bool), BulkTensorWriter>,
    tensor_buf: Vec<u8>,
}

fn new_disk_vector<const N: usize>(config: &CompactConfig) -> Result<DiskVector<N>> {
    match &config.temp_dir {
        Some(dir) => DiskVector::new_with_temp_dir(dir, config.mem_limit_tuples),
        None => Ok(DiskVector::new_in_memory()),
    }
}

impl<'a, 'g> ValueRewriter<'a, 'g> {
    fn new(
        src: &'a GraphCatalog,
        vfs: &'a Vfs,
        parent_dir: &'a Path,
        dst_path: &'a Path,
        cleanup: &'g mut CleanupGuard<'a>,
        config: &CompactConfig,
    ) -> Result<Self> {
        Ok(Self {
            src,
            vfs,
            parent_dir,
            dst_path,
            cleanup,
            external_writer: ExternalWriter::new(PAGE_SIZE as u64),
            ext_remap: HashMap::new(),
            ext_dedup: HashMap::new(),
            ext2id_vec: new_disk_vector(config)?,
            tensor_writers: HashMap::new(),
            tensor_buf: Vec::new(),
        })
    }

    fn rewrite_ext_offset<W: Write>(&mut self, old_offset: u64, db_writer: &mut W) -> Result<u64> {
        if let Some(&new_off) = self.ext_remap.get(&old_offset) {
            return Ok(new_off);
        }
        let bytes = self.src.strings.get_bytes(old_offset)?;
        if let Some(&new_off) = self.ext_dedup.get(bytes.as_slice()) {
            self.ext_remap.insert(old_offset, new_off);
            return Ok(new_off);
        }

        let new_off = self.external_writer.add_bytes(db_writer, &bytes)?;
        let len16 = bytes.len().min(u16::MAX as usize) as u16;
        let h = hash64(&bytes);
        let mut rec = [0u8; 16];
        rec[0..2].copy_from_slice(&len16.to_be_bytes());
        rec[2..10].copy_from_slice(&h.to_be_bytes());
        rec[10] = ((new_off >> 40) & 0xFF) as u8;
        rec[11] = ((new_off >> 32) & 0xFF) as u8;
        rec[12] = ((new_off >> 24) & 0xFF) as u8;
        rec[13] = ((new_off >> 16) & 0xFF) as u8;
        rec[14] = ((new_off >> 8) & 0xFF) as u8;
        rec[15] = (new_off & 0xFF) as u8;
        self.ext2id_vec.push(Record::new(rec))?;

        self.ext_dedup.insert(bytes.into_boxed_slice(), new_off);
        self.ext_remap.insert(old_offset, new_off);
        Ok(new_off)
    }

    /// Rewrites a 9-byte `ValueID` record (`NodeName` or property value), remapping external
    /// offsets and tensor slots into the compacted file.
    fn rewrite_value_bytes<W: Write>(
        &mut self,
        entity_id: u64,
        key_id: Option<u32>,
        is_edge: bool,
        mut val_bytes: [u8; 9],
        db_writer: &mut W,
    ) -> Result<[u8; 9]> {
        let disk_type = ValueDiskType::try_from(val_bytes[0])?;
        match disk_type {
            ValueDiskType::StrExt
            | ValueDiskType::HexExt
            | ValueDiskType::Uuid
            | ValueDiskType::List
            | ValueDiskType::Dict => {
                let old_off = Value::decode_ext_offset(&val_bytes);
                let new_off = self.rewrite_ext_offset(old_off, db_writer)?;
                val_bytes[3] = ((new_off >> 40) & 0xFF) as u8;
                val_bytes[4] = ((new_off >> 32) & 0xFF) as u8;
                val_bytes[5] = ((new_off >> 24) & 0xFF) as u8;
                val_bytes[6] = ((new_off >> 16) & 0xFF) as u8;
                val_bytes[7] = ((new_off >> 8) & 0xFF) as u8;
                val_bytes[8] = (new_off & 0xFF) as u8;
                Ok(val_bytes)
            }
            ValueDiskType::TensorF32 | ValueDiskType::TensorF64 => {
                let Some(kid) = key_id else {
                    return Err(DatabaseError::InvalidNodeFormat(
                        crate::storage::page::PageId::unassigned(),
                        "Unexpected tensor record in node_name".into(),
                    ));
                };
                let val_rec = Record::new(val_bytes);
                let (ty, old_slot) = Value::decode_tensor_record(&val_rec).ok_or_else(|| {
                    DatabaseError::InvalidNodeFormat(
                        crate::storage::page::PageId::unassigned(),
                        "Invalid tensor record during compaction".into(),
                    )
                })?;
                let store = self
                    .src
                    .get_tensor_store(KeyId::new(kid, self.src.graph_id), ty, is_edge)?
                    .ok_or_else(|| {
                        DatabaseError::InvalidNodeFormat(
                            crate::storage::page::PageId::unassigned(),
                            format!("Missing tensor store for key {kid} {ty:?}"),
                        )
                    })?;
                let norm = store.read_raw_slot(old_slot, &mut self.tensor_buf)?;

                let class = (kid, ty, is_edge);
                if !self.tensor_writers.contains_key(&class) {
                    let paths =
                        tensor_spill_paths(self.parent_dir, self.dst_path, kid, ty, is_edge);
                    let tw = BulkTensorWriter::create(self.vfs, &paths)?;
                    self.cleanup.spill_files.extend(paths);
                    self.tensor_writers.insert(class, tw);
                }
                let new_slot = self.tensor_writers.get_mut(&class).unwrap().append(
                    entity_id,
                    &self.tensor_buf,
                    norm,
                )?;
                val_bytes[5..9].copy_from_slice(&new_slot.to_be_bytes());
                Ok(val_bytes)
            }
            // All inline value types carry no external offsets or slot IDs.
            ValueDiskType::StrInl
            | ValueDiskType::HexInl
            | ValueDiskType::Integer
            | ValueDiskType::Decimal
            | ValueDiskType::Double
            | ValueDiskType::Bool
            | ValueDiskType::DateTime
            | ValueDiskType::Invalid
            | ValueDiskType::Uint64
            | ValueDiskType::Node
            | ValueDiskType::Edge
            | ValueDiskType::Label
            | ValueDiskType::Key => Ok(val_bytes),
        }
    }
}

#[inline]
fn decode_u48_be(b: &[u8]) -> u64 {
    ((b[0] as u64) << 40)
        | ((b[1] as u64) << 32)
        | ((b[2] as u64) << 24)
        | ((b[3] as u64) << 16)
        | ((b[4] as u64) << 8)
        | (b[5] as u64)
}

/// Regenerates a brand-new, optimally laid-out single-file `.db` at `dst_path` from an open
/// [`GraphCatalog`].
///
/// The caller must hold at least a shared read lock on `src` so the source database is not
/// modified concurrently while being compacted.
pub fn compact_catalog_to_file(
    src: &GraphCatalog,
    dst_path: &Path,
    vfs: &Vfs,
    config: &CompactConfig,
) -> Result<CompactSummary> {
    let started = Instant::now();
    let pages_before = src.buffer_manager.page_count(src.graph_id)?;
    let bytes_before = (pages_before as u64) * (PAGE_SIZE as u64);
    let free_pages_reclaimed = src.page_allocator.free_page_count(&src.catalog_root)?;

    // Snapshot source metadata (dictionaries, deletion watermarks, secondary indexes).
    let (labels_vec, keys_vec, deleted_nodes, deleted_edges, secondary_indexes) = {
        let stats = src.stats.read().unwrap();
        let mut sec: Vec<SecondaryIndexMeta> = stats.secondary_indexes.values().cloned().collect();
        sec.sort_by_key(|m| m.id);
        (
            stats.labels_vec.clone(),
            stats.keys_vec.clone(),
            stats.deleted_nodes,
            stats.deleted_edges,
            sec,
        )
    };

    let parent_dir = match dst_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    if !vfs.exists(&parent_dir) {
        vfs.create_dir_all(&parent_dir)?;
    }

    let mut cleanup = CleanupGuard::new(vfs, dst_path.to_path_buf());
    let db_file = vfs.open(dst_path, OpenMode::CreateTruncate)?;
    let mut db_writer = BufWriter::with_capacity(256 * 1024, DbFileWriter::new(db_file));
    // Placeholder Page 0; rewritten once all trees, strings, and tensor extents are placed.
    db_writer.write_all(&[0u8; PAGE_SIZE])?;

    let mut node_name_vec: DiskVector<15> = new_disk_vector(config)?;
    let mut nkv_vec: DiskVector<19> = new_disk_vector(config)?;
    let mut ekv_vec: DiskVector<19> = new_disk_vector(config)?;

    let mut nkv_sorted = true;
    let mut prev_nkv: Option<[u8; 19]> = None;
    let mut ekv_sorted = true;
    let mut prev_ekv: Option<[u8; 19]> = None;

    // Phase 1: Scan the 3 primary external/tensor-bearing trees, writing packed external pages
    // sequentially from Page 1 and spilling live tensors into contiguous slot streams.
    let mut rewriter = ValueRewriter::new(src, vfs, &parent_dir, dst_path, &mut cleanup, config)?;

    // 1a. node_name: Node(6) + Name(9)
    for rec_res in src
        .node_name
        .get_range(&Record::zero(), &Record::max_value())?
    {
        let rec = rec_res?;
        let mut out = *rec.as_bytes();
        let node_id = decode_u48_be(&out[0..6]);
        let name_bytes: [u8; 9] = out[6..15].try_into().unwrap();
        let new_name =
            rewriter.rewrite_value_bytes(node_id, None, false, name_bytes, &mut db_writer)?;
        out[6..15].copy_from_slice(&new_name);
        node_name_vec.push(Record::new(out))?;
    }

    // 1b. node_key_value: Node(6) + Key(4) + Value(9)
    for rec_res in src
        .node_key_value
        .get_range(&Record::zero(), &Record::max_value())?
    {
        let rec = rec_res?;
        let mut out = *rec.as_bytes();
        let node_id = decode_u48_be(&out[0..6]);
        let key_id = u32::from_be_bytes(out[6..10].try_into().unwrap());
        let val_bytes: [u8; 9] = out[10..19].try_into().unwrap();
        let new_val = rewriter.rewrite_value_bytes(
            node_id,
            Some(key_id),
            false,
            val_bytes,
            &mut db_writer,
        )?;
        out[10..19].copy_from_slice(&new_val);
        if nkv_sorted && prev_nkv.is_some_and(|p| out < p) {
            nkv_sorted = false;
        }
        prev_nkv = Some(out);
        nkv_vec.push(Record::new(out))?;
    }

    // 1c. edge_key_value: Edge(6) + Key(4) + Value(9)
    for rec_res in src
        .edge_key_value
        .get_range(&Record::zero(), &Record::max_value())?
    {
        let rec = rec_res?;
        let mut out = *rec.as_bytes();
        let edge_id = decode_u48_be(&out[0..6]);
        let key_id = u32::from_be_bytes(out[6..10].try_into().unwrap());
        let val_bytes: [u8; 9] = out[10..19].try_into().unwrap();
        let new_val =
            rewriter.rewrite_value_bytes(edge_id, Some(key_id), true, val_bytes, &mut db_writer)?;
        out[10..19].copy_from_slice(&new_val);
        if ekv_sorted && prev_ekv.is_some_and(|p| out < p) {
            ekv_sorted = false;
        }
        prev_ekv = Some(out);
        ekv_vec.push(Record::new(out))?;
    }

    let (first_str_page, last_str_page) = rewriter.external_writer.finish(&mut db_writer)?;
    let mut ext2id_vec = rewriter.ext2id_vec;
    let mut tensor_writers = rewriter.tensor_writers;
    // Free dedup/remap maps before sorting B+Trees.
    drop(rewriter.ext_remap);
    drop(rewriter.ext_dedup);

    ext2id_vec.finish_appends()?;
    node_name_vec.finish_appends()?;
    nkv_vec.finish_appends()?;
    ekv_vec.finish_appends()?;

    // Phase 2: Bottom-up bulk-load all 14 core B+Trees sequentially onto contiguous pages.
    let mut current_page = if last_str_page > 0 {
        last_str_page + 1
    } else {
        1
    };

    // 1. ext2id: Bpt<16>
    let p_ext2id: [usize; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    let (r_ext, _, _) = ext2id_vec.create_bpt_timed_opts(
        &mut db_writer,
        &p_ext2id,
        current_page,
        NoStat,
        false,
        true,
    )?;
    let bpt_ext2id = r_ext.root_page_number;
    current_page += r_ext.total_pages;
    drop(ext2id_vec);

    // 2. node_name: Bpt<15> (already strictly sorted by NodeId)
    let p_node_name: [usize; 15] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14];
    let mut node_counter = CountStat::default();
    let (r_nn, _, _) = node_name_vec.create_bpt_timed_opts(
        &mut db_writer,
        &p_node_name,
        current_page,
        &mut node_counter,
        true,
        true,
    )?;
    let node_count = node_counter.count;
    let bpt_node_name = r_nn.root_page_number;
    current_page += r_nn.total_pages;

    // 3. name_node: Bpt<15> -> Name(9) + Node(6)
    let p_name_node: [usize; 15] = [6, 7, 8, 9, 10, 11, 12, 13, 14, 0, 1, 2, 3, 4, 5];
    let (r_nm, _, _) = node_name_vec.create_bpt_timed_opts(
        &mut db_writer,
        &p_name_node,
        current_page,
        NoStat,
        false,
        true,
    )?;
    let bpt_name_node = r_nm.root_page_number;
    current_page += r_nm.total_pages;
    drop(node_name_vec);

    // 4. node_label: Bpt<10> (streamed directly from source in key order!)
    let mut node_label_counter = CountStat::default();
    let r_nl = bulk_load_fallible(
        &mut db_writer,
        src.node_label
            .get_range(&Record::zero(), &Record::max_value())?,
        current_page,
        &mut node_label_counter,
    )?;
    let node_label_count = node_label_counter.count;
    let bpt_node_label = r_nl.root_page_number;
    current_page += r_nl.total_pages;

    // 5. label_node: Bpt<10> (streamed directly from source in key order!)
    let mut label_stat = DictCountStat::new();
    let r_ln = bulk_load_fallible(
        &mut db_writer,
        src.label_node
            .get_range(&Record::zero(), &Record::max_value())?,
        current_page,
        &mut label_stat,
    )?;
    label_stat.finish();
    let bpt_label_node = r_ln.root_page_number;
    current_page += r_ln.total_pages;

    // 6. node_key_value: Bpt<19> -> Node(6) + Key(4) + Value(9)
    let p_nkv: [usize; 19] = [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
    ];
    let mut nkv_counter = CountStat::default();
    let (r_nkv, _, _) = nkv_vec.create_bpt_timed_opts(
        &mut db_writer,
        &p_nkv,
        current_page,
        &mut nkv_counter,
        nkv_sorted,
        true,
    )?;
    let node_key_count = nkv_counter.count;
    let bpt_node_key_value = r_nkv.root_page_number;
    current_page += r_nkv.total_pages;

    // 7. key_value_node: Bpt<19> -> Key(4) + Value(9) + Node(6)
    let p_kvn: [usize; 19] = [
        6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 0, 1, 2, 3, 4, 5,
    ];
    let mut node_key_stat = DictCountStat::new();
    let (r_kvn, _, _) = nkv_vec.create_bpt_timed_opts(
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
    drop(nkv_vec);

    // 8. edge_key_value: Bpt<19> -> Edge(6) + Key(4) + Value(9)
    let p_ekv: [usize; 19] = [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
    ];
    let mut ekv_counter = CountStat::default();
    let (r_ekv, _, _) = ekv_vec.create_bpt_timed_opts(
        &mut db_writer,
        &p_ekv,
        current_page,
        &mut ekv_counter,
        ekv_sorted,
        true,
    )?;
    let edge_key_count = ekv_counter.count;
    let bpt_edge_key_value = r_ekv.root_page_number;
    current_page += r_ekv.total_pages;

    // 9. key_value_edge: Bpt<19> -> Key(4) + Value(9) + Edge(6)
    let p_kve: [usize; 19] = [
        6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 0, 1, 2, 3, 4, 5,
    ];
    let mut edge_key_stat = DictCountStat::new();
    let (r_kve, _, _) = ekv_vec.create_bpt_timed_opts(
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
    drop(ekv_vec);

    // 10-14. All 5 edge B+Trees stream directly from source in exact key order!
    let mut edge_counter = CountStat::default();
    let r_eftl = bulk_load_fallible(
        &mut db_writer,
        src.edge_from_to_label
            .get_range(&Record::zero(), &Record::max_value())?,
        current_page,
        &mut edge_counter,
    )?;
    let edge_count = edge_counter.count;
    let bpt_edge_from_to_label = r_eftl.root_page_number;
    current_page += r_eftl.total_pages;

    let r_ftle = bulk_load_fallible(
        &mut db_writer,
        src.from_to_label_edge
            .get_range(&Record::zero(), &Record::max_value())?,
        current_page,
        NoStat,
    )?;
    let bpt_from_to_label_edge = r_ftle.root_page_number;
    current_page += r_ftle.total_pages;

    let r_tlfe = bulk_load_fallible(
        &mut db_writer,
        src.to_label_from_edge
            .get_range(&Record::zero(), &Record::max_value())?,
        current_page,
        NoStat,
    )?;
    let bpt_to_label_from_edge = r_tlfe.root_page_number;
    current_page += r_tlfe.total_pages;

    let mut edge_label_stat = DictCountStat::new();
    let r_lfte = bulk_load_fallible(
        &mut db_writer,
        src.label_from_to_edge
            .get_range(&Record::zero(), &Record::max_value())?,
        current_page,
        &mut edge_label_stat,
    )?;
    edge_label_stat.finish();
    let bpt_label_from_to_edge = r_lfte.root_page_number;
    current_page += r_lfte.total_pages;

    let r_ltfe = bulk_load_fallible(
        &mut db_writer,
        src.label_to_from_edge
            .get_range(&Record::zero(), &Record::max_value())?,
        current_page,
        NoStat,
    )?;
    let bpt_label_to_from_edge = r_ltfe.root_page_number;
    current_page += r_ltfe.total_pages;

    // Phase 3: Write freshly packed contiguous tensor extents (0 free slots, 0 free extents).
    let mut tensor_types = TensorTypes::default();
    let mut classes: Vec<_> = tensor_writers.keys().copied().collect();
    classes.sort();
    for class in classes {
        let (key_id, ty, is_edge) = class;
        let tw = tensor_writers.remove(&class).unwrap();
        let n = tw.slot_count;
        let (vecs, recs) = tw.into_files()?;
        let s = ty.dtype.byte_len(ty.dim as usize);
        let (header, next_page) =
            write_tensor_extents(&mut db_writer, current_page, s, n, &vecs, &recs, &[])?;
        current_page = next_page;
        tensor_types
            .find_or_add(key_id, ty)
            .map_err(DatabaseError::QueryExecution)?;
        tensor_types
            .get_mut(key_id, ty)
            .unwrap()
            .set_store(is_edge, header);
    }
    cleanup.cleanup_spills();

    // Phase 4: Finalize Page 0 and catalog continuation pages.
    let db_file = db_writer
        .into_inner()
        .map_err(|e| e.into_error())?
        .into_file();
    finalize_compacted_catalog(
        &db_file,
        CatalogRoots {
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
        },
        CatalogCounts {
            node_count,
            edge_count,
            node_label_count,
            node_key_count,
            edge_key_count,
            deleted_nodes,
            deleted_edges,
            node_label_counts: label_stat.counts,
            edge_label_counts: edge_label_stat.counts,
            node_key_counts: node_key_stat.counts,
            edge_key_counts: edge_key_stat.counts,
        },
        &labels_vec,
        &keys_vec,
        &tensor_types,
    )?;
    drop(db_file);

    // Phase 5: Reopen the compacted file to bulk-rebuild all secondary indexes (onto sequential
    // appended pages since OFFSET_GC_PAGE == 0) and optionally verify full integrity.
    let mut secondary_indexes_rebuilt = 0usize;
    let pages_after = if !secondary_indexes.is_empty() || config.verify {
        let dst_bm = BufferManager::new_with_vfs(config.buffer_pool_bytes, vfs.clone())?;
        let dst_gid = dst_bm.register_graph(dst_path)?;
        let dst_catalog = GraphCatalog::open(dst_bm.clone(), dst_gid)?;

        for meta in &secondary_indexes {
            match meta.kind {
                IndexKind::TextTrie if meta.root_page != 0 && meta.aux_page != 0 => {
                    let cfg = TextIndexConfig::decode(&meta.config)?;
                    dst_catalog.create_text_index(
                        &meta.name,
                        meta.target,
                        &meta.key_or_label,
                        cfg,
                    )?;
                    secondary_indexes_rebuilt += 1;
                }
                IndexKind::Bm25
                    if meta.root_page != 0 && Bm25Config::is_encoded_config(&meta.config) =>
                {
                    let cfg = Bm25Config::decode(&meta.config)?;
                    dst_catalog.create_bm25_index(
                        &meta.name,
                        meta.target,
                        &meta.key_or_label,
                        cfg,
                    )?;
                    secondary_indexes_rebuilt += 1;
                }
                _ => {
                    // Preserve placeholder or custom secondary index descriptors verbatim.
                    let preserved = SecondaryIndexMeta::new(
                        &meta.name,
                        meta.kind,
                        meta.target,
                        &meta.key_or_label,
                    )
                    .with_root_page(0)
                    .with_aux_page(0)
                    .with_config(meta.config.clone());
                    dst_catalog.register_secondary_index(preserved)?;
                }
            }
        }

        dst_bm.flush_graph(dst_gid)?;
        dst_bm.with_file(dst_gid, |f| f.sync_all())??;

        if config.verify {
            let problems = dst_catalog.check_integrity()?;
            if !problems.is_empty() {
                return Err(DatabaseError::CorruptedDatabase(
                    dst_path.to_path_buf(),
                    format!(
                        "Compacted database failed integrity verification ({} problem(s)): {}",
                        problems.len(),
                        problems.join("; ")
                    ),
                ));
            }
        }

        dst_bm.page_count(dst_gid)?
    } else {
        (vfs.file_len(dst_path)? / PAGE_SIZE as u64) as u32
    };

    vfs.sync_parent_dir(dst_path)?;
    cleanup.keep_output();

    Ok(CompactSummary {
        pages_before,
        pages_after,
        bytes_before,
        bytes_after: (pages_after as u64) * (PAGE_SIZE as u64),
        free_pages_reclaimed,
        node_count,
        edge_count,
        secondary_indexes_rebuilt,
        elapsed_secs: started.elapsed().as_secs_f64(),
    })
}

struct CatalogRoots {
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
}

struct CatalogCounts {
    node_count: u64,
    edge_count: u64,
    node_label_count: u64,
    node_key_count: u64,
    edge_key_count: u64,
    deleted_nodes: u64,
    deleted_edges: u64,
    node_label_counts: HashMap<u32, u64>,
    edge_label_counts: HashMap<u32, u64>,
    node_key_counts: HashMap<u32, u64>,
    edge_key_counts: HashMap<u32, u64>,
}

fn finalize_compacted_catalog(
    db_file: &DbFile,
    roots: CatalogRoots,
    counts: CatalogCounts,
    labels_vec: &[String],
    keys_vec: &[String],
    tensor_types: &TensorTypes,
) -> Result<()> {
    let mut page0 = [0u8; PAGE_SIZE];

    page0[0..8].copy_from_slice(&MAGIC_NUMBER);
    CURRENT_FORMAT_VERSION.write_page0(&mut page0);

    write_u32(&mut page0, OFFSET_BPT_NODE_NAME, roots.bpt_node_name);
    write_u32(&mut page0, OFFSET_BPT_NAME_NODE, roots.bpt_name_node);
    write_u32(&mut page0, OFFSET_BPT_NODE_LABEL, roots.bpt_node_label);
    write_u32(&mut page0, OFFSET_BPT_LABEL_NODE, roots.bpt_label_node);
    write_u32(
        &mut page0,
        OFFSET_BPT_NODE_KEY_VALUE,
        roots.bpt_node_key_value,
    );
    write_u32(
        &mut page0,
        OFFSET_BPT_KEY_VALUE_NODE,
        roots.bpt_key_value_node,
    );
    write_u32(
        &mut page0,
        OFFSET_BPT_EDGE_KEY_VALUE,
        roots.bpt_edge_key_value,
    );
    write_u32(
        &mut page0,
        OFFSET_BPT_KEY_VALUE_EDGE,
        roots.bpt_key_value_edge,
    );
    write_u32(
        &mut page0,
        OFFSET_BPT_EDGE_FROM_TO_LABEL,
        roots.bpt_edge_from_to_label,
    );
    write_u32(
        &mut page0,
        OFFSET_BPT_FROM_TO_LABEL_EDGE,
        roots.bpt_from_to_label_edge,
    );
    write_u32(
        &mut page0,
        OFFSET_BPT_TO_LABEL_FROM_EDGE,
        roots.bpt_to_label_from_edge,
    );
    write_u32(
        &mut page0,
        OFFSET_BPT_LABEL_FROM_TO_EDGE,
        roots.bpt_label_from_to_edge,
    );
    write_u32(
        &mut page0,
        OFFSET_BPT_LABEL_TO_FROM_EDGE,
        roots.bpt_label_to_from_edge,
    );
    write_u32(&mut page0, OFFSET_BPT_EXT2ID, roots.bpt_ext2id);

    write_u32(&mut page0, OFFSET_FIRST_STR_PAGE, roots.first_str_page);
    write_u32(&mut page0, OFFSET_LAST_STR_PAGE, roots.last_str_page);
    write_u32(&mut page0, OFFSET_GC_PAGE, 0);

    write_u64(&mut page0, OFFSET_NODE_COUNT, counts.node_count);
    write_u64(&mut page0, OFFSET_EDGE_COUNT, counts.edge_count);
    write_u64(&mut page0, OFFSET_NODE_LABEL_COUNT, counts.node_label_count);
    write_u64(&mut page0, OFFSET_NODE_KEY_COUNT, counts.node_key_count);
    write_u64(&mut page0, OFFSET_EDGE_KEY_COUNT, counts.edge_key_count);
    write_u64(&mut page0, OFFSET_DELETED_NODES, counts.deleted_nodes);
    write_u64(&mut page0, OFFSET_DELETED_EDGES, counts.deleted_edges);

    let file_len = db_file.len()?;
    let mut next_free_page = (file_len / PAGE_SIZE as u64) as u32;

    let mut current_buf = page0;
    let mut current_offset = OFFSET_START_STATS;
    let mut continuation_pages: Vec<[u8; PAGE_SIZE]> = Vec::new();

    let mut write_dict_entry = |buf: &mut [u8; PAGE_SIZE],
                                stat_type: StatType,
                                name: &str,
                                id: u32,
                                n_count: u64,
                                e_count: u64,
                                cur_off: &mut usize| {
        let name_bytes = name.as_bytes();
        let item_size = 1 + 2 + name_bytes.len() + 4 + 8 + 8;

        if *cur_off + item_size >= OFFSET_NEXT_CATALOG_PAGE {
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
    };

    for (i, name) in labels_vec.iter().enumerate() {
        let id = i as u32;
        let n_count = counts.node_label_counts.get(&id).copied().unwrap_or(0);
        let e_count = counts.edge_label_counts.get(&id).copied().unwrap_or(0);
        write_dict_entry(
            &mut current_buf,
            StatType::Label,
            name,
            id,
            n_count,
            e_count,
            &mut current_offset,
        );
    }

    for (i, name) in keys_vec.iter().enumerate() {
        let id = i as u32;
        let n_count = counts.node_key_counts.get(&id).copied().unwrap_or(0);
        let e_count = counts.edge_key_counts.get(&id).copied().unwrap_or(0);
        write_dict_entry(
            &mut current_buf,
            StatType::Key,
            name,
            id,
            n_count,
            e_count,
            &mut current_offset,
        );
    }

    for meta in tensor_types.values() {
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

    if current_offset < OFFSET_NEXT_CATALOG_PAGE {
        current_buf[current_offset] = StatType::PageEnd as u8;
    }
    write_u32(&mut current_buf, OFFSET_NEXT_CATALOG_PAGE, 0);

    if continuation_pages.is_empty() {
        db_file.write_all_at(&current_buf, 0)?;
    } else {
        db_file.write_all_at(&continuation_pages[0], 0)?;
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
