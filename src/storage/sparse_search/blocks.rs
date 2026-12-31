//! Block-compressed BM25 postings (`backend_kind = 2`, the "blocks" backend).
//!
//! Layout (all pages journaled through the buffer manager like any other index pages):
//! - **Block directory**: `BPlusTree<26>` keyed by `(term_id 4B BE, first_doc_id 6B BE)`,
//!   payload `(block_page 4B BE, num_docs 2B BE, max_tf 2B BE, min_doc_len 2B BE,
//!   last_doc_id 6B BE)`. One record per block; blocks partition each term's postings in
//!   doc order.
//! - **Block pages**: one 4 KB page per block of up to [`BLOCK_CAPACITY`] docs:
//!   `[num_docs u16 LE | max_tf u16 LE | min_doc_len u16 LE | per doc: varint(doc_delta),
//!   varint(tf), varint(doc_len)]`, the first delta being the absolute doc id.
//!
//! Per-block `(max_tf, min_doc_len)` give a guaranteed score upper bound under any query-time
//! `k1`/`b`/`avgdl` (the same argument as the term-level stats), exposed through
//! [`crate::storage::sparse_search::cursor::PostingCursor::block_max_bound`].
//!
//! Updates rewrite the affected block in place (split on overflow past capacity, page freed
//! when a block empties). Block bounds are recomputed exactly on rewrite; term-level bounds
//! keep the usual loosen-on-delete semantics.

use std::sync::Arc;

use crate::catalog::page_allocator::PageAllocator;
use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::{BPlusTree, BptIter, Record};
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PageGuard, PageId};
use crate::storage::sparse_search::cursor::{
    Bm25Scoring, MAX_ENTITY_ID, PostingCursor, PostingPayload,
};

/// Maximum documents per block. 128 docs × worst-case 13 varint bytes + 6-byte header fits
/// comfortably in one 4 KB page.
pub const BLOCK_CAPACITY: usize = 128;

/// Borrowed page-reclamation context for mutations that orphan block pages (the catalog
/// owns the allocator and the pinned catalog root; the index hook passes both down).
pub struct PageReclaim<'a> {
    pub allocator: &'a PageAllocator,
    pub catalog_root: &'a PageGuard,
}

/// Directory record: `(term_id, first_doc)` key + `(page, num_docs, max_tf, min_len, last_doc)`.
pub const DIR_RECORD_SIZE: usize = 26;

const BLK_NUM_DOCS: usize = 0; // u16 LE
const BLK_MAX_TF: usize = 2; // u16 LE
const BLK_MIN_LEN: usize = 4; // u16 LE
const BLK_PAYLOAD: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockDescriptor {
    pub term_id: u32,
    pub first_doc: u64,
    pub page: u32,
    pub num_docs: u16,
    pub max_tf: u16,
    pub min_doc_len: u16,
    pub last_doc: u64,
}

pub fn encode_dir_record(d: &BlockDescriptor) -> Record<DIR_RECORD_SIZE> {
    let mut b = [0u8; DIR_RECORD_SIZE];
    b[0..4].copy_from_slice(&d.term_id.to_be_bytes());
    b[4..10].copy_from_slice(&d.first_doc.to_be_bytes()[2..8]);
    b[10..14].copy_from_slice(&d.page.to_be_bytes());
    b[14..16].copy_from_slice(&d.num_docs.to_be_bytes());
    b[16..18].copy_from_slice(&d.max_tf.to_be_bytes());
    b[18..20].copy_from_slice(&d.min_doc_len.to_be_bytes());
    b[20..26].copy_from_slice(&d.last_doc.to_be_bytes()[2..8]);
    Record::new(b)
}

pub fn decode_dir_record(rec: &Record<DIR_RECORD_SIZE>) -> BlockDescriptor {
    let b = rec.as_bytes();
    let mut first = [0u8; 8];
    first[2..8].copy_from_slice(&b[4..10]);
    let mut last = [0u8; 8];
    last[2..8].copy_from_slice(&b[20..26]);
    BlockDescriptor {
        term_id: u32::from_be_bytes(b[0..4].try_into().unwrap()),
        first_doc: u64::from_be_bytes(first),
        page: u32::from_be_bytes(b[10..14].try_into().unwrap()),
        num_docs: u16::from_be_bytes(b[14..16].try_into().unwrap()),
        max_tf: u16::from_be_bytes(b[16..18].try_into().unwrap()),
        min_doc_len: u16::from_be_bytes(b[18..20].try_into().unwrap()),
        last_doc: u64::from_be_bytes(last),
    }
}

fn dir_min(term_id: u32) -> Record<DIR_RECORD_SIZE> {
    let mut b = [0u8; DIR_RECORD_SIZE];
    b[0..4].copy_from_slice(&term_id.to_be_bytes());
    Record::new(b)
}

fn dir_max(term_id: u32) -> Record<DIR_RECORD_SIZE> {
    let mut b = [0xFFu8; DIR_RECORD_SIZE];
    b[0..4].copy_from_slice(&term_id.to_be_bytes());
    b[4..10].copy_from_slice(&MAX_ENTITY_ID.to_be_bytes()[2..8]);
    Record::new(b)
}

/// Upper bound covering every record with key prefix `(term_id, doc_id)`: the payload bytes
/// are maximized so a block starting exactly at `doc_id` is included in reverse probes.
fn dir_key(term_id: u32, doc_id: u64) -> Record<DIR_RECORD_SIZE> {
    let mut b = [0xFFu8; DIR_RECORD_SIZE];
    b[0..4].copy_from_slice(&term_id.to_be_bytes());
    b[4..10].copy_from_slice(&doc_id.to_be_bytes()[2..8]);
    Record::new(b)
}

/// Unsigned LEB128.
fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<u64> {
    let mut v = 0u64;
    let mut shift = 0u32;
    loop {
        let Some(&byte) = bytes.get(*pos) else {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                "Truncated varint in BM25 block".into(),
            ));
        };
        *pos += 1;
        v |= ((byte & 0x7F) as u64) << shift;
        if byte & 0x80 == 0 {
            return Ok(v);
        }
        shift += 7;
        if shift >= 64 {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                "Overlong varint in BM25 block".into(),
            ));
        }
    }
}

/// One decoded block: postings sorted by `(doc_id, tf, doc_len)`.
#[derive(Debug, Clone, Default)]
pub struct DecodedBlock {
    pub docs: Vec<(u64, u16, u16)>,
}

impl DecodedBlock {
    pub fn bounds(&self) -> (u16, u16) {
        let mut max_tf = 0u16;
        let mut min_len = u16::MAX;
        for &(_, tf, dl) in &self.docs {
            max_tf = max_tf.max(tf);
            min_len = min_len.min(dl);
        }
        (max_tf, min_len)
    }

    fn encode_page(&self, page: &PageGuard) {
        let (max_tf, min_len) = self.bounds();
        let mut payload = Vec::with_capacity(BLK_PAYLOAD + self.docs.len() * 4);
        let mut prev = 0u64;
        for &(doc, tf, dl) in &self.docs {
            put_varint(&mut payload, doc - prev);
            put_varint(&mut payload, tf as u64);
            put_varint(&mut payload, dl as u64);
            prev = doc;
        }
        let mut data = page.write();
        data.fill(0);
        data[BLK_NUM_DOCS..BLK_NUM_DOCS + 2]
            .copy_from_slice(&(self.docs.len() as u16).to_le_bytes());
        data[BLK_MAX_TF..BLK_MAX_TF + 2].copy_from_slice(&max_tf.to_le_bytes());
        data[BLK_MIN_LEN..BLK_MIN_LEN + 2].copy_from_slice(&min_len.to_le_bytes());
        data[BLK_PAYLOAD..BLK_PAYLOAD + payload.len()].copy_from_slice(&payload);
    }

    fn decode_page_into(page: &PageGuard, docs: &mut Vec<(u64, u16, u16)>) -> Result<()> {
        let data = page.read();
        let num_docs =
            u16::from_le_bytes(data[BLK_NUM_DOCS..BLK_NUM_DOCS + 2].try_into().unwrap()) as usize;
        if num_docs > BLOCK_CAPACITY {
            return Err(DatabaseError::InvalidNodeFormat(
                page.page_id(),
                format!(
                    "BM25 block num_docs {} exceeds capacity {}",
                    num_docs, BLOCK_CAPACITY
                ),
            ));
        }
        docs.clear();
        docs.reserve(num_docs);
        let mut pos = BLK_PAYLOAD;
        let mut prev = 0u64;
        for _ in 0..num_docs {
            let delta = read_varint(&data[..], &mut pos)?;
            let tf = read_varint(&data[..], &mut pos)?;
            let dl = read_varint(&data[..], &mut pos)?;
            let doc = prev + delta;
            docs.push((doc, tf as u16, dl as u16));
            prev = doc;
        }
        Ok(())
    }

    fn decode_page(page: &PageGuard) -> Result<Self> {
        let mut docs = Vec::new();
        Self::decode_page_into(page, &mut docs)?;
        Ok(Self { docs })
    }

    /// First index with `doc_id >= target` (binary search).
    fn lower_bound(&self, target: u64) -> usize {
        self.docs.partition_point(|&(d, _, _)| d < target)
    }
}

/// The block-compressed postings store: a block directory plus one page per block.
#[derive(Debug, Clone)]
pub struct BlockStore {
    pub directory: BPlusTree<DIR_RECORD_SIZE>,
    buffer_manager: Arc<BufferManager>,
    graph_id: u32,
}

impl BlockStore {
    pub fn create(buffer_manager: Arc<BufferManager>, graph_id: u32) -> Result<Self> {
        Ok(Self {
            directory: BPlusTree::create(buffer_manager.clone(), graph_id)?,
            buffer_manager,
            graph_id,
        })
    }

    pub fn open(buffer_manager: Arc<BufferManager>, graph_id: u32, root_page: u32) -> Self {
        Self {
            directory: BPlusTree::open(buffer_manager.clone(), PageId::new(graph_id, root_page)),
            buffer_manager,
            graph_id,
        }
    }

    pub fn root_page(&self) -> u32 {
        self.directory.root_page_id.page_number
    }

    /// Bulk-builds from postings sorted by `(term_id, doc_id, tf, doc_len)` (deduplicated by
    /// the caller, as in the B+Tree backend).
    pub fn bulk_build(
        buffer_manager: Arc<BufferManager>,
        graph_id: u32,
        postings: &[(u32, u64, u16, u16)],
    ) -> Result<Self> {
        let mut dir_records: Vec<Record<DIR_RECORD_SIZE>> = Vec::new();
        let mut i = 0usize;
        while i < postings.len() {
            let term_id = postings[i].0;
            let mut j = i;
            while j < postings.len() && postings[j].0 == term_id {
                j += 1;
            }
            let mut chunk_start = i;
            while chunk_start < j {
                let mut chunk_end = (chunk_start + BLOCK_CAPACITY).min(j);
                if chunk_end < j && postings[chunk_end - 1].1 == postings[chunk_end].1 {
                    let doc = postings[chunk_end].1;
                    let mut back = chunk_end;
                    while back > chunk_start && postings[back - 1].1 == doc {
                        back -= 1;
                    }
                    if back > chunk_start {
                        chunk_end = back;
                    }
                }
                let block = DecodedBlock {
                    docs: postings[chunk_start..chunk_end]
                        .iter()
                        .map(|&(_, d, t, l)| (d, t, l))
                        .collect(),
                };
                let page = buffer_manager.allocate_page(graph_id)?;
                block.encode_page(&page);
                let (max_tf, min_len) = block.bounds();
                dir_records.push(encode_dir_record(&BlockDescriptor {
                    term_id,
                    first_doc: block.docs[0].0,
                    page: page.page_number(),
                    num_docs: block.docs.len() as u16,
                    max_tf,
                    min_doc_len: min_len,
                    last_doc: block.docs[block.docs.len() - 1].0,
                }));
                chunk_start = chunk_end;
            }
            i = j;
        }
        // Postings arrive sorted, so directory records are already in key order.
        let (directory, _) = BPlusTree::bulk_load_into_buffer_manager(
            buffer_manager.clone(),
            graph_id,
            dir_records,
        )?;
        Ok(Self {
            directory,
            buffer_manager,
            graph_id,
        })
    }

    fn load_block(&self, desc: &BlockDescriptor) -> Result<DecodedBlock> {
        let page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, desc.page))?;
        DecodedBlock::decode_page(&page)
    }

    fn load_block_into(&self, desc: &BlockDescriptor, block: &mut DecodedBlock) -> Result<()> {
        let page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, desc.page))?;
        DecodedBlock::decode_page_into(&page, &mut block.docs)
    }

    /// The block with the largest `first_doc <= doc_id`, if any (one reverse-range probe).
    fn predecessor(&self, term_id: u32, doc_id: u64) -> Result<Option<BlockDescriptor>> {
        let mut iter = self
            .directory
            .get_range_rev(&dir_min(term_id), &dir_key(term_id, doc_id))?;
        match iter.next() {
            Some(Ok(rec)) => Ok(Some(decode_dir_record(&rec))),
            Some(Err(e)) => Err(e),
            None => Ok(None),
        }
    }

    fn first_block(&self, term_id: u32) -> Result<Option<BlockDescriptor>> {
        match self
            .directory
            .first_in_range(&dir_min(term_id), &dir_max(term_id))?
        {
            Some(rec) => Ok(Some(decode_dir_record(&rec))),
            None => Ok(None),
        }
    }

    fn write_block(&self, desc: &BlockDescriptor, block: &DecodedBlock) -> Result<BlockDescriptor> {
        let page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, desc.page))?;
        block.encode_page(&page);
        let (max_tf, min_len) = block.bounds();
        Ok(BlockDescriptor {
            term_id: desc.term_id,
            first_doc: block.docs[0].0,
            page: desc.page,
            num_docs: block.docs.len() as u16,
            max_tf,
            min_doc_len: min_len,
            last_doc: block.docs[block.docs.len() - 1].0,
        })
    }

    /// Replaces a directory record whose key may have changed (delete + insert).
    fn replace_dir_record(&self, old: &BlockDescriptor, new: &BlockDescriptor) -> Result<()> {
        self.directory.delete(&encode_dir_record(old))?;
        self.directory.insert(&encode_dir_record(new))?;
        Ok(())
    }

    /// Exact point lookup of one posting's `(tf, doc_len)`.
    pub fn get_posting(&self, term_id: u32, doc_id: u64) -> Result<Option<(u16, u16)>> {
        let Some(desc) = self.predecessor(term_id, doc_id)? else {
            return Ok(None);
        };
        if doc_id > desc.last_doc {
            return Ok(None);
        }
        let block = self.load_block(&desc)?;
        let pos = block.lower_bound(doc_id);
        match block.docs.get(pos) {
            Some(&(d, tf, dl)) if d == doc_id => Ok(Some((tf, dl))),
            _ => Ok(None),
        }
    }

    /// Inserts one posting; `Ok(false)` when the exact posting already exists (T2 df rule).
    /// Rewrites the affected block, splitting it when it grows past [`BLOCK_CAPACITY`].
    pub fn insert_posting(&self, term_id: u32, doc_id: u64, tf: u16, dl: u16) -> Result<bool> {
        let target = match self.predecessor(term_id, doc_id)? {
            Some(desc) => Some(desc),
            None => self.first_block(term_id)?,
        };
        let Some(desc) = target else {
            // First posting of this term.
            let block = DecodedBlock {
                docs: vec![(doc_id, tf, dl)],
            };
            let page = self.buffer_manager.allocate_page(self.graph_id)?;
            block.encode_page(&page);
            let (max_tf, min_len) = block.bounds();
            self.directory.insert(&encode_dir_record(&BlockDescriptor {
                term_id,
                first_doc: doc_id,
                page: page.page_number(),
                num_docs: 1,
                max_tf,
                min_doc_len: min_len,
                last_doc: doc_id,
            }))?;
            return Ok(true);
        };

        let mut block = self.load_block(&desc)?;
        // Full-tuple order keeps repeated-key postings (same doc, different tf/dl) sorted
        // exactly like the B+Tree backend's byte-ordered records.
        let pos = block.docs.partition_point(|&p| p < (doc_id, tf, dl));
        if block.docs.get(pos) == Some(&(doc_id, tf, dl)) {
            return Ok(false);
        }
        block.docs.insert(pos, (doc_id, tf, dl));

        if block.docs.len() > BLOCK_CAPACITY {
            // Right-edge appends keep the full left block (optimal for sequential inserts);
            // interior inserts split at the midpoint to avoid 1-doc page explosion.
            let mut split_at = if pos == BLOCK_CAPACITY {
                BLOCK_CAPACITY
            } else {
                BLOCK_CAPACITY / 2
            };
            // Keep repeated-key postings (same doc_id) together in one block when possible.
            if block.docs[split_at - 1].0 == block.docs[split_at].0 {
                let doc = block.docs[split_at].0;
                let mut right = split_at;
                while right < block.docs.len() && block.docs[right].0 == doc {
                    right += 1;
                }
                if right < block.docs.len() {
                    split_at = right;
                } else {
                    let mut left = split_at;
                    while left > 0 && block.docs[left - 1].0 == doc {
                        left -= 1;
                    }
                    if left > 0 {
                        split_at = left;
                    }
                }
            }
            let tail = DecodedBlock {
                docs: block.docs.split_off(split_at),
            };
            let new_desc = self.write_block(&desc, &block)?;
            self.replace_dir_record(&desc, &new_desc)?;
            let tail_page = self.buffer_manager.allocate_page(self.graph_id)?;
            tail.encode_page(&tail_page);
            let (max_tf, min_len) = tail.bounds();
            self.directory.insert(&encode_dir_record(&BlockDescriptor {
                term_id,
                first_doc: tail.docs[0].0,
                page: tail_page.page_number(),
                num_docs: tail.docs.len() as u16,
                max_tf,
                min_doc_len: min_len,
                last_doc: tail.docs[tail.docs.len() - 1].0,
            }))?;
        } else {
            let new_desc = self.write_block(&desc, &block)?;
            self.replace_dir_record(&desc, &new_desc)?;
        }
        Ok(true)
    }

    /// Removes one exact posting; `Ok(false)` when it was not there (T2 df rule). Frees the
    /// block page through `reclaim` when the block empties. Block bounds are recomputed
    /// exactly; term-level bounds keep the usual loosen-on-delete semantics.
    pub fn remove_posting(
        &self,
        term_id: u32,
        doc_id: u64,
        tf: u16,
        dl: u16,
        reclaim: &PageReclaim<'_>,
    ) -> Result<bool> {
        let iter = self
            .directory
            .get_range_rev(&dir_min(term_id), &dir_key(term_id, doc_id))?;
        for rec_res in iter {
            let desc = decode_dir_record(&rec_res?);
            if doc_id > desc.last_doc {
                return Ok(false);
            }
            let mut block = self.load_block(&desc)?;
            let pos = block.docs.partition_point(|&p| p < (doc_id, tf, dl));
            if block.docs.get(pos) == Some(&(doc_id, tf, dl)) {
                block.docs.remove(pos);
                if block.docs.is_empty() {
                    self.directory.delete(&encode_dir_record(&desc))?;
                    reclaim
                        .allocator
                        .free_page(desc.page, reclaim.catalog_root)?;
                    return Ok(true);
                }
                let new_desc = self.write_block(&desc, &block)?;
                self.replace_dir_record(&desc, &new_desc)?;
                return Ok(true);
            }
            // Only another block ending at the same doc_id can still hold a repeated-key posting.
            if desc.first_doc < doc_id {
                return Ok(false);
            }
        }
        Ok(false)
    }

    /// Iterator over a term's directory records (ascending block order).
    pub fn term_blocks(&self, term_id: u32) -> Result<BptIter<DIR_RECORD_SIZE>> {
        self.directory
            .get_range(&dir_min(term_id), &dir_max(term_id))
    }

    /// Streams every posting in `(term_id, doc_id)` order (rebuild/verification scans).
    pub fn scan(&self) -> Result<BlockScan> {
        Ok(BlockScan {
            store: self.clone(),
            dir_iter: self.directory.get_range(
                &Record::new([0u8; DIR_RECORD_SIZE]),
                &Record::new([0xFFu8; DIR_RECORD_SIZE]),
            )?,
            current: None,
            pos: 0,
        })
    }

    /// Every page owned by the block store: directory tree pages plus all block pages.
    pub fn collect_all_pages(&self) -> Result<Vec<u32>> {
        let mut pages = self.directory.collect_all_pages()?;
        let iter = self.directory.get_range(
            &Record::new([0u8; DIR_RECORD_SIZE]),
            &Record::new([0xFFu8; DIR_RECORD_SIZE]),
        )?;
        for rec_res in iter {
            let desc = decode_dir_record(&rec_res?);
            pages.push(desc.page);
        }
        Ok(pages)
    }

    /// Reclaims directory pages and every block page listed in the directory.
    pub fn free_all_pages(
        &self,
        page_allocator: &PageAllocator,
        catalog_root: &PageGuard,
    ) -> Result<usize> {
        let pages = self.collect_all_pages()?;
        for pg in &pages {
            page_allocator.free_page(*pg, catalog_root)?;
        }
        Ok(pages.len())
    }
}

/// Streaming scan of all postings in `(term_id, doc_id)` order.
pub struct BlockScan {
    store: BlockStore,
    dir_iter: BptIter<DIR_RECORD_SIZE>,
    current: Option<(u32, DecodedBlock)>,
    pos: usize,
}

impl Iterator for BlockScan {
    type Item = Result<(u32, u64, u16, u16)>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((term_id, block)) = &self.current
                && self.pos < block.docs.len()
            {
                let (d, tf, dl) = block.docs[self.pos];
                self.pos += 1;
                return Some(Ok((*term_id, d, tf, dl)));
            }
            match self.dir_iter.next() {
                Some(Ok(rec)) => {
                    let desc = decode_dir_record(&rec);
                    match self.store.load_block(&desc) {
                        Ok(block) => {
                            self.current = Some((desc.term_id, block));
                            self.pos = 0;
                        }
                        Err(e) => return Some(Err(e)),
                    }
                }
                Some(Err(e)) => return Some(Err(e)),
                None => return None,
            }
        }
    }
}

/// [`PostingCursor`] over one term's blocks with lazy page decoding: directory records
/// supply `doc_id()`, `block_max_bound()`, `block_end_doc_id()`, and `shallow_seek()`
/// without touching any 4 KB block page, so blocks skipped by BMW are never read or decoded.
pub struct BmwBm25Cursor {
    term_id: u32,
    store: BlockStore,
    dir_iter: BptIter<DIR_RECORD_SIZE>,
    desc: Option<BlockDescriptor>,
    block: DecodedBlock,
    pos: usize,
    decoded: bool,
    idf_weight: f64,
    scoring: Bm25Scoring,
    upper_bound: f64,
    block_ub: f64,
    blocks_decoded: usize,
}

impl BmwBm25Cursor {
    pub fn new(
        store: &BlockStore,
        term_id: u32,
        idf_weight: f64,
        scoring: Bm25Scoring,
        upper_bound: f64,
    ) -> Result<Self> {
        let mut cursor = Self {
            term_id,
            store: store.clone(),
            dir_iter: store.term_blocks(term_id)?,
            desc: None,
            block: DecodedBlock::default(),
            pos: 0,
            decoded: false,
            idf_weight,
            scoring,
            upper_bound,
            block_ub: 0.0,
            blocks_decoded: 0,
        };
        cursor.advance_dir_only()?;
        Ok(cursor)
    }

    /// Number of 4 KB posting block pages decoded so far by this cursor.
    pub fn blocks_decoded(&self) -> usize {
        self.blocks_decoded
    }

    #[inline]
    fn compute_block_ub(&self, desc: &BlockDescriptor) -> f64 {
        self.idf_weight * self.scoring.tf_norm(desc.max_tf, desc.min_doc_len.max(1))
    }

    #[cold]
    #[inline(never)]
    fn advance_dir_only(&mut self) -> Result<()> {
        match self.dir_iter.next() {
            Some(Ok(rec)) => {
                let desc = decode_dir_record(&rec);
                self.block_ub = self.compute_block_ub(&desc);
                self.desc = Some(desc);
                self.decoded = false;
                self.pos = 0;
            }
            Some(Err(e)) => return Err(e),
            None => {
                self.desc = None;
                self.block_ub = 0.0;
                self.decoded = false;
                self.pos = 0;
            }
        }
        Ok(())
    }

    #[inline]
    fn ensure_decoded(&mut self) -> Result<()> {
        if !self.decoded {
            self.decode_current_block()?;
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn decode_current_block(&mut self) -> Result<()> {
        if let Some(desc) = self.desc {
            self.store.load_block_into(&desc, &mut self.block)?;
            self.decoded = true;
            self.blocks_decoded += 1;
        }
        Ok(())
    }

    #[inline]
    fn current_doc(&self) -> Option<u64> {
        if self.decoded {
            self.block.docs.get(self.pos).map(|&(d, _, _)| d)
        } else {
            self.desc.map(|d| d.first_doc)
        }
    }

    /// Cold fallback for callers that read `score_current()` / `payload()` on an undecoded
    /// cursor without calling `ensure_current_decoded()` first.
    #[cold]
    #[inline(never)]
    fn decode_first_fallback(&self) -> Option<(u16, u16)> {
        let desc = self.desc?;
        let block = self.store.load_block(&desc).ok()?;
        block.docs.first().map(|&(_, tf, dl)| (tf, dl))
    }

    #[cold]
    #[inline(never)]
    fn next_undecoded(&mut self) -> Result<()> {
        let Some(desc) = self.desc else {
            return Ok(());
        };
        if desc.num_docs <= 1 {
            return self.advance_dir_only();
        }
        self.decode_current_block()?;
        self.pos = 1;
        if self.pos >= self.block.docs.len() {
            self.advance_dir_only()?;
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn seek_slow(&mut self, target_doc_id: u64) -> Result<()> {
        let Some(desc) = self.desc else {
            return Ok(());
        };
        if target_doc_id <= desc.last_doc {
            self.decode_current_block()?;
            let rel = self.block.docs[self.pos..].partition_point(|&(d, _, _)| d < target_doc_id);
            self.pos += rel;
            return Ok(());
        }
        // Skip directory entries using only their 26-byte descriptors; stay lazy if the
        // target block already begins at or after `target_doc_id` so chain-skipping
        // multiple blocks reads zero block pages.
        loop {
            match self.dir_iter.next() {
                Some(Ok(rec)) => {
                    let next_desc = decode_dir_record(&rec);
                    if next_desc.last_doc >= target_doc_id {
                        self.block_ub = self.compute_block_ub(&next_desc);
                        self.desc = Some(next_desc);
                        self.decoded = false;
                        self.pos = 0;
                        if target_doc_id > next_desc.first_doc {
                            self.decode_current_block()?;
                            self.pos = self.block.lower_bound(target_doc_id);
                        }
                        return Ok(());
                    }
                }
                Some(Err(e)) => return Err(e),
                None => {
                    self.desc = None;
                    self.block_ub = 0.0;
                    self.decoded = false;
                    self.pos = 0;
                    return Ok(());
                }
            }
        }
    }
}

impl PostingCursor for BmwBm25Cursor {
    #[inline]
    fn term_id(&self) -> u32 {
        self.term_id
    }

    #[inline]
    fn doc_id(&self) -> Option<u64> {
        self.current_doc()
    }

    #[inline]
    fn payload(&self) -> PostingPayload {
        if self.decoded {
            match self.block.docs.get(self.pos) {
                Some(&(_, tf, dl)) => PostingPayload::Bm25 { tf, doc_len: dl },
                None => PostingPayload::Bm25 { tf: 0, doc_len: 0 },
            }
        } else {
            match self.decode_first_fallback() {
                Some((tf, doc_len)) => PostingPayload::Bm25 { tf, doc_len },
                None => PostingPayload::Bm25 { tf: 0, doc_len: 0 },
            }
        }
    }

    #[inline]
    fn next(&mut self) -> Result<()> {
        if self.decoded {
            self.pos += 1;
            if self.pos < self.block.docs.len() {
                return Ok(());
            }
            return self.advance_dir_only();
        }
        self.next_undecoded()
    }

    #[inline]
    fn seek(&mut self, target_doc_id: u64) -> Result<()> {
        if let Some(cur) = self.current_doc() {
            if cur >= target_doc_id {
                return Ok(());
            }
            if self.decoded
                && let Some(desc) = self.desc
                && target_doc_id <= desc.last_doc
            {
                let rel =
                    self.block.docs[self.pos..].partition_point(|&(d, _, _)| d < target_doc_id);
                self.pos += rel;
                return Ok(());
            }
            return self.seek_slow(target_doc_id);
        }
        Ok(())
    }

    #[inline]
    fn upper_bound(&self) -> f64 {
        self.upper_bound
    }

    #[inline]
    fn score_current(&self) -> f64 {
        if self.decoded {
            match self.block.docs.get(self.pos) {
                Some(&(_, tf, dl)) => self.idf_weight * self.scoring.tf_norm(tf, dl),
                None => 0.0,
            }
        } else {
            match self.decode_first_fallback() {
                Some((tf, dl)) => self.idf_weight * self.scoring.tf_norm(tf, dl),
                None => 0.0,
            }
        }
    }

    #[inline]
    fn block_max_bound(&self) -> f64 {
        self.block_ub
    }

    #[inline]
    fn block_end_doc_id(&self) -> Option<u64> {
        self.desc.map(|d| d.last_doc)
    }

    fn shallow_seek(&mut self, target_doc_id: u64) -> Result<()> {
        let Some(desc) = self.desc else {
            return Ok(());
        };
        if target_doc_id <= desc.last_doc {
            return Ok(());
        }
        loop {
            match self.dir_iter.next() {
                Some(Ok(rec)) => {
                    let next_desc = decode_dir_record(&rec);
                    if next_desc.last_doc >= target_doc_id {
                        self.block_ub = self.compute_block_ub(&next_desc);
                        self.desc = Some(next_desc);
                        self.decoded = false;
                        self.pos = 0;
                        return Ok(());
                    }
                }
                Some(Err(e)) => return Err(e),
                None => {
                    self.desc = None;
                    self.block_ub = 0.0;
                    self.decoded = false;
                    self.pos = 0;
                    return Ok(());
                }
            }
        }
    }

    #[inline]
    fn ensure_current_decoded(&mut self) -> Result<()> {
        self.ensure_decoded()
    }
}
