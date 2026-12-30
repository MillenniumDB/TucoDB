use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};

use crate::catalog::graph_catalog::GraphCatalog;
use crate::catalog::index_hook::{MutationEvent, SecondaryIndex};
use crate::catalog::page_allocator::PageAllocator;
use crate::catalog::stats::{IndexKind, IndexTarget, SecondaryIndexMeta};
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::{BPlusTree, Record};
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PageGuard, PageId};
use crate::storage::sparse_search::blocks::{BlockStore, BmwBm25Cursor, PageReclaim};
use crate::storage::sparse_search::cursor::{
    Bm25Scoring, BptBm25Cursor, EntityFilter, MAX_ENTITY_ID, PostingCursor, PostingPayload,
    bm25_idf, decode_bm25_posting, encode_bm25_posting, maxscore_above_threshold_with_cancel,
    maxscore_top_k_with_cancel, maxscore_top_k_with_floor_and_cancel,
};
use crate::storage::sparse_search::stem::StemmerType;
use crate::storage::sparse_search::stopwords::StopwordList;
use crate::storage::text_search::normalize::NormalizeType;
use crate::storage::text_search::tokenize::TokenizeType;
use crate::storage::text_search::trie::PagedTrie;

const CONFIG_VERSION: u8 = 3;

const BM25_MAGIC: [u8; 4] = *b"BM25";
const BM25_HEADER_VERSION: u32 = 1;
const BACKEND_BPLUS_TREE: u8 = 1;
const BACKEND_BLOCKS: u8 = 2;

/// Physical postings backend of a BM25 index, chosen at `CREATE` time
/// (`WITH { backend: "bpt" | "blocks" }`) and recorded in the index header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Bm25Backend {
    /// One B+Tree record per posting (default, backend kind 1).
    #[default]
    Bpt,
    /// Block-compressed postings: 128-doc varint blocks with per-block upper bounds
    /// (backend kind 2, see [`crate::storage::sparse_search::blocks`]).
    Blocks,
}

impl Bm25Backend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bpt => "bpt",
            Self::Blocks => "blocks",
        }
    }

    pub fn from_option_str(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "bpt" => Some(Self::Bpt),
            "blocks" => Some(Self::Blocks),
            _ => None,
        }
    }

    pub fn header_kind(self) -> u8 {
        match self {
            Self::Bpt => BACKEND_BPLUS_TREE,
            Self::Blocks => BACKEND_BLOCKS,
        }
    }

    pub fn from_header_kind(kind: u8) -> Option<Self> {
        match kind {
            BACKEND_BPLUS_TREE => Some(Self::Bpt),
            BACKEND_BLOCKS => Some(Self::Blocks),
            _ => None,
        }
    }
}

// Header page byte offsets
const HDR_MAGIC: usize = 0; // 4 bytes
const HDR_VERSION: usize = 4; // 4 bytes
const HDR_BACKEND_KIND: usize = 8; // 1 byte
const HDR_TRIE_HEADER_PAGE: usize = 12; // 4 bytes
const HDR_POSTINGS_ROOT_PAGE: usize = 16; // 4 bytes
const HDR_TERM_STATS_ROOT_PAGE: usize = 20; // 4 bytes
const HDR_DOC_COUNT: usize = 24; // 8 bytes
const HDR_TOTAL_TOKENS: usize = 32; // 8 bytes

pub const DEFAULT_BM25_K1: f64 = 1.2;
pub const DEFAULT_BM25_B: f64 = 0.75;

/// Persistent BM25 index configuration stored inside [`SecondaryIndexMeta::config`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bm25Config {
    pub normalize: NormalizeType,
    pub tokenize: TokenizeType,
    pub stopwords: StopwordList,
    pub k1: f64,
    pub b: f64,
    pub backend: Bm25Backend,
    pub stemmer: StemmerType,
}

impl Default for Bm25Config {
    fn default() -> Self {
        Self {
            normalize: NormalizeType::default(),
            tokenize: TokenizeType::default(),
            stopwords: StopwordList::None,
            k1: DEFAULT_BM25_K1,
            b: DEFAULT_BM25_B,
            backend: Bm25Backend::default(),
            stemmer: StemmerType::default(),
        }
    }
}

impl Bm25Config {
    /// Whether the normalized token `norm` is a stopword. The lists hold `nfkdCasefold` forms,
    /// so with `normalize: identity` membership is decided on the folded token (`The` is a
    /// stopword like `the`), while kept tokens stay unchanged (T4).
    pub fn is_stopword(&self, norm: &str) -> bool {
        match self.normalize {
            NormalizeType::Identity if !matches!(self.stopwords, StopwordList::None) => self
                .stopwords
                .is_stopword(&NormalizeType::NfkdCasefold.normalize(norm)),
            _ => self.stopwords.is_stopword(norm),
        }
    }

    pub fn new(
        normalize: NormalizeType,
        tokenize: TokenizeType,
        stopwords: StopwordList,
        k1: f64,
        b: f64,
    ) -> Self {
        Self {
            normalize,
            tokenize,
            stopwords,
            k1,
            b,
            backend: Bm25Backend::default(),
            stemmer: StemmerType::default(),
        }
    }

    /// Sets the physical postings backend (default [`Bm25Backend::Bpt`]).
    pub fn with_backend(mut self, backend: Bm25Backend) -> Self {
        self.backend = backend;
        self
    }

    /// Sets the stemmer (default [`StemmerType::None`]). Like the normalization table, the
    /// stemmer is fixed at CREATE time; changing it requires dropping and recreating the index.
    pub fn with_stemmer(mut self, stemmer: StemmerType) -> Self {
        self.stemmer = stemmer;
        self
    }

    pub fn validate(&self) -> Result<()> {
        validate_k1_b(self.k1, self.b)
    }

    pub const CONFIG_MAGIC: [u8; 4] = *b"BM25";

    pub fn is_encoded_config(bytes: &[u8]) -> bool {
        bytes.len() >= 24 && bytes[0..4] == Self::CONFIG_MAGIC
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(26);
        out.extend_from_slice(&Self::CONFIG_MAGIC);
        out.push(CONFIG_VERSION);
        out.push(self.normalize as u8);
        out.push(self.tokenize as u8);
        out.push(self.stopwords as u8);
        out.extend_from_slice(&self.k1.to_le_bytes());
        out.extend_from_slice(&self.b.to_le_bytes());
        out.push(self.backend.header_kind());
        out.push(self.stemmer as u8);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        // v1 (24 bytes) predates the backend byte; v2 (25) predates the stemmer byte.
        // Both decode with the missing fields defaulted, so existing indexes keep working.
        let version = bytes.get(4).copied().unwrap_or(0);
        if bytes.len() < 24
            || bytes[0..4] != Self::CONFIG_MAGIC
            || !(1..=CONFIG_VERSION).contains(&version)
        {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Invalid Bm25Config payload ({} bytes)", bytes.len()),
            ));
        }
        let backend = if version == 1 {
            Bm25Backend::Bpt
        } else {
            if bytes.len() < 25 {
                return Err(DatabaseError::InvalidNodeFormat(
                    PageId::unassigned(),
                    format!(
                        "Truncated Bm25Config v{version} payload ({} bytes)",
                        bytes.len()
                    ),
                ));
            }
            Bm25Backend::from_header_kind(bytes[24]).ok_or_else(|| {
                DatabaseError::InvalidNodeFormat(
                    PageId::unassigned(),
                    format!("Unknown BM25 backend byte: {}", bytes[24]),
                )
            })?
        };
        let stemmer = if version >= 3 {
            if bytes.len() < 26 {
                return Err(DatabaseError::InvalidNodeFormat(
                    PageId::unassigned(),
                    format!("Truncated Bm25Config v3 payload ({} bytes)", bytes.len()),
                ));
            }
            StemmerType::from_u8(bytes[25]).ok_or_else(|| {
                DatabaseError::InvalidNodeFormat(
                    PageId::unassigned(),
                    format!("Unknown BM25 stemmer byte: {}", bytes[25]),
                )
            })?
        } else {
            StemmerType::None
        };
        let normalize = NormalizeType::from_u8(bytes[5]).ok_or_else(|| {
            DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Unknown NormalizeType byte: {}", bytes[5]),
            )
        })?;
        let tokenize = TokenizeType::from_u8(bytes[6]).ok_or_else(|| {
            DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Unknown TokenizeType byte: {}", bytes[6]),
            )
        })?;
        let stopwords = StopwordList::from_u8(bytes[7]).ok_or_else(|| {
            DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Unknown StopwordList byte: {}", bytes[7]),
            )
        })?;
        let k1 = f64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let b = f64::from_le_bytes(bytes[16..24].try_into().unwrap());
        Ok(Self {
            normalize,
            tokenize,
            stopwords,
            k1,
            b,
            backend,
            stemmer,
        })
    }
}

/// Summary returned after building/populating a BM25 index.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bm25BuildSummary {
    pub indexed_elements: u64,
    pub total_tokens: u64,
    pub unique_terms: u64,
}

/// Streaming posting scan: `(term_id, entity_id, tf, doc_len)` in key order.
pub type PostingScanIter<'a> = Box<dyn Iterator<Item = Result<(u32, u64, u16, u16)>> + 'a>;

/// The physical postings storage of a BM25 index: record-per-posting B+Tree (backend 1) or
/// block-compressed pages behind a block directory (backend 2). Both expose the same
/// posting-level operations; retrieval cursors and scans dispatch on the variant.
#[derive(Debug, Clone)]
pub enum PostingsStore {
    Bpt(BPlusTree<14>),
    Blocks(BlockStore),
}

impl PostingsStore {
    pub fn backend(&self) -> Bm25Backend {
        match self {
            Self::Bpt(_) => Bm25Backend::Bpt,
            Self::Blocks(_) => Bm25Backend::Blocks,
        }
    }

    pub fn root_page(&self) -> u32 {
        match self {
            Self::Bpt(t) => t.root_page_id.page_number,
            Self::Blocks(s) => s.root_page(),
        }
    }

    /// Inserts one posting; `Ok(false)` when the exact posting already exists (T2 df rule).
    pub fn insert_posting(&self, term_id: u32, entity_id: u64, tf: u16, dl: u16) -> Result<bool> {
        match self {
            Self::Bpt(t) => t.insert(&encode_bm25_posting(term_id, entity_id, tf, dl)),
            Self::Blocks(s) => s.insert_posting(term_id, entity_id, tf, dl),
        }
    }

    /// Removes one exact posting; `Ok(false)` when it was not there (T2 df rule).
    pub fn remove_posting(
        &self,
        term_id: u32,
        entity_id: u64,
        tf: u16,
        dl: u16,
        reclaim: &PageReclaim<'_>,
    ) -> Result<bool> {
        match self {
            Self::Bpt(t) => t.delete(&encode_bm25_posting(term_id, entity_id, tf, dl)),
            Self::Blocks(s) => s.remove_posting(term_id, entity_id, tf, dl, reclaim),
        }
    }

    /// Exact point lookup of one posting's `(tf, doc_len)`.
    pub fn get_posting(&self, term_id: u32, entity_id: u64) -> Result<Option<(u16, u16)>> {
        match self {
            Self::Bpt(t) => {
                let min_rec = encode_bm25_posting(term_id, entity_id, 0, 0);
                let max_rec = encode_bm25_posting(term_id, entity_id, u16::MAX, u16::MAX);
                match t.get_range(&min_rec, &max_rec)?.next() {
                    Some(rec) => {
                        let (_, _, tf, dl) = decode_bm25_posting(&rec?);
                        Ok(Some((tf, dl)))
                    }
                    None => Ok(None),
                }
            }
            Self::Blocks(s) => s.get_posting(term_id, entity_id),
        }
    }

    /// Streams every posting in `(term_id, entity_id, tf, doc_len)` order.
    pub fn scan_postings(&self) -> Result<PostingScanIter<'_>> {
        match self {
            Self::Bpt(t) => {
                let min_rec = encode_bm25_posting(0, 0, 0, 0);
                let max_rec = encode_bm25_posting(u32::MAX, MAX_ENTITY_ID, u16::MAX, u16::MAX);
                Ok(Box::new(t.get_range(&min_rec, &max_rec)?.map(|r| {
                    let (tid, eid, tf, dl) = decode_bm25_posting(&r?);
                    Ok((tid, eid, tf, dl))
                })))
            }
            Self::Blocks(s) => Ok(Box::new(s.scan()?)),
        }
    }

    /// Every page the postings storage owns (tree/directory pages plus block pages).
    pub fn collect_all_pages(&self) -> Result<Vec<u32>> {
        match self {
            Self::Bpt(t) => t.collect_all_pages(),
            Self::Blocks(s) => s.collect_all_pages(),
        }
    }

    /// All postings as backend-1 records (verification helpers such as `check_df`).
    pub fn all_posting_records(&self) -> Result<Vec<Record<14>>> {
        match self {
            Self::Bpt(t) => t.all_records(),
            Self::Blocks(_) => Ok(self
                .scan_postings()?
                .map(|r| {
                    let (tid, eid, tf, dl) = r?;
                    Ok(encode_bm25_posting(tid, eid, tf, dl))
                })
                .collect::<Result<Vec<_>>>()?),
        }
    }
}

/// Retrieval cursor over either postings backend; dispatches [`PostingCursor`] calls.
pub enum Bm25Cursor {
    Bpt(BptBm25Cursor),
    Blocks(BmwBm25Cursor),
}

impl PostingCursor for Bm25Cursor {
    #[inline]
    fn term_id(&self) -> u32 {
        match self {
            Self::Bpt(c) => c.term_id(),
            Self::Blocks(c) => c.term_id(),
        }
    }

    #[inline]
    fn doc_id(&self) -> Option<u64> {
        match self {
            Self::Bpt(c) => c.doc_id(),
            Self::Blocks(c) => c.doc_id(),
        }
    }

    #[inline]
    fn payload(&self) -> PostingPayload {
        match self {
            Self::Bpt(c) => c.payload(),
            Self::Blocks(c) => c.payload(),
        }
    }

    #[inline]
    fn next(&mut self) -> Result<()> {
        match self {
            Self::Bpt(c) => c.next(),
            Self::Blocks(c) => c.next(),
        }
    }

    #[inline]
    fn seek(&mut self, target_doc_id: u64) -> Result<()> {
        match self {
            Self::Bpt(c) => c.seek(target_doc_id),
            Self::Blocks(c) => c.seek(target_doc_id),
        }
    }

    #[inline]
    fn upper_bound(&self) -> f64 {
        match self {
            Self::Bpt(c) => c.upper_bound(),
            Self::Blocks(c) => c.upper_bound(),
        }
    }

    #[inline]
    fn score_current(&self) -> f64 {
        match self {
            Self::Bpt(c) => c.score_current(),
            Self::Blocks(c) => c.score_current(),
        }
    }

    #[inline]
    fn block_max_bound(&self) -> f64 {
        match self {
            Self::Bpt(c) => c.block_max_bound(),
            Self::Blocks(c) => c.block_max_bound(),
        }
    }

    #[inline]
    fn block_end_doc_id(&self) -> Option<u64> {
        match self {
            Self::Bpt(c) => c.block_end_doc_id(),
            Self::Blocks(c) => c.block_end_doc_id(),
        }
    }

    #[inline]
    fn shallow_seek(&mut self, target_doc_id: u64) -> Result<()> {
        match self {
            Self::Bpt(c) => c.shallow_seek(target_doc_id),
            Self::Blocks(c) => c.shallow_seek(target_doc_id),
        }
    }

    #[inline]
    fn ensure_current_decoded(&mut self) -> Result<()> {
        match self {
            Self::Bpt(c) => c.ensure_current_decoded(),
            Self::Blocks(c) => c.ensure_current_decoded(),
        }
    }
}

/// A single entity hit returned by [`Bm25Index::search_top_k`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bm25SearchHit {
    /// 48-bit `NodeId` or `EdgeId` (depending on `meta.target`).
    pub entity_id: u64,
    /// BM25 relevance score (higher is better).
    pub score: f64,
}

/// One query term resolved against the index vocabulary: its posting-list identity,
/// IDF weight (IDF × query term frequency) and guaranteed score upper bound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreparedTerm {
    pub term_id: u32,
    pub idf_weight: f64,
    pub upper_bound: f64,
}

/// A query analyzed and resolved against one BM25 index, ready for repeated scoring.
///
/// `terms` is sorted by ascending `term_id`: the canonical summation order shared by
/// MaxScore retrieval, [`Bm25Index::score_entities`] and per-entity scoring, so all paths
/// produce bit-identical scores for the same (query, entity). `avgdl`, `k1` and `b` are
/// snapshotted at preparation time; a query execution holds a read permit for its whole
/// lifetime, so the corpus cannot change underneath a prepared query.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedQuery {
    /// Indexed query terms with positive IDF weight, in ascending `term_id` order.
    /// Empty when the corpus is empty or no query term is indexed.
    pub terms: Vec<PreparedTerm>,
    pub k1: f64,
    pub b: f64,
    pub avgdl: f64,
    /// Precomputed TF-normalization constants for this snapshot; shared by every scoring
    /// path so results stay bit-identical.
    pub scoring: Bm25Scoring,
}

/// Reusable analyzer buffers: the token vector (with its string buffers) and the
/// term-frequency map keep their capacity across documents during a bulk scan.
#[derive(Default)]
struct AnalyzeScratch {
    tokens: Vec<String>,
    counts: HashMap<String, usize>,
}

/// Validates BM25 scoring parameters (shared by config validation and query preparation).
fn validate_k1_b(k1: f64, b: f64) -> Result<()> {
    if !k1.is_finite() || k1 < 0.0 {
        return Err(DatabaseError::QueryExecution(format!(
            "BM25 k1 must be a finite number >= 0.0, got {}",
            k1
        )));
    }
    if !b.is_finite() || !(0.0..=1.0).contains(&b) {
        return Err(DatabaseError::QueryExecution(format!(
            "BM25 b must be a finite number in [0.0, 1.0], got {}",
            b
        )));
    }
    Ok(())
}

/// Encodes `(term_id: 4B BE, max_tf: 2B BE, min_doc_len: 2B BE)` into an 8-byte B+Tree record.
#[inline]
fn encode_term_stats(term_id: u32, max_tf: u16, min_doc_len: u16) -> Record<8> {
    let mut bytes = [0u8; 8];
    bytes[0..4].copy_from_slice(&term_id.to_be_bytes());
    bytes[4..6].copy_from_slice(&max_tf.to_be_bytes());
    bytes[6..8].copy_from_slice(&min_doc_len.to_be_bytes());
    Record::new(bytes)
}

/// Decodes `(term_id, max_tf, min_doc_len)` from an 8-byte term-stats record.
#[inline]
fn decode_term_stats(rec: &Record<8>) -> (u32, u16, u16) {
    let b = rec.as_bytes();
    let term_id = u32::from_be_bytes(b[0..4].try_into().unwrap());
    let max_tf = u16::from_be_bytes(b[4..6].try_into().unwrap());
    let min_doc_len = u16::from_be_bytes(b[6..8].try_into().unwrap());
    (term_id, max_tf, min_doc_len)
}

/// Single-file persistent BM25 sparse inverted index backed by [`BufferManager`] 4 KB pages.
///
/// Layout inside the single `.db` file:
/// - **Header page** (`header_page_num`): magic, version, backend tag, sub-tree roots, corpus stats (`N`, `total_tokens`).
/// - **Term dictionary** (`PagedTrie`): normalized token -> `(term_id, df)`.
/// - **Term upper-bound stats** (`BPlusTree<8>`): `term_id -> (max_tf, min_doc_len)` for live exact MaxScore bounds.
/// - **Postings** ([`PostingsStore`]): doc-ID ordered `(term_id, entity_id, tf, doc_len)` —
///   one B+Tree record per posting (backend 1) or 128-doc varint blocks (backend 2).
#[derive(Debug)]
pub struct Bm25Index {
    buffer_manager: Arc<BufferManager>,
    graph_id: u32,
    header_page_num: u32,
    pub trie: PagedTrie,
    pub postings: PostingsStore,
    pub term_stats: BPlusTree<8>,
    pub config: Bm25Config,
    pub target: IndexTarget,
    write_lock: Mutex<()>,
}

impl Bm25Index {
    /// Creates an empty `Bm25Index` inside `graph_id`'s single `.db` file.
    pub fn create(
        buffer_manager: Arc<BufferManager>,
        graph_id: u32,
        target: IndexTarget,
        config: Bm25Config,
    ) -> Result<Self> {
        config.validate()?;
        let header_page = buffer_manager.allocate_page(graph_id)?;
        let header_page_num = header_page.page_number();

        let trie = PagedTrie::create(buffer_manager.clone(), graph_id)?;
        let postings = match config.backend {
            Bm25Backend::Bpt => {
                PostingsStore::Bpt(BPlusTree::<14>::create(buffer_manager.clone(), graph_id)?)
            }
            Bm25Backend::Blocks => {
                PostingsStore::Blocks(BlockStore::create(buffer_manager.clone(), graph_id)?)
            }
        };
        let term_stats = BPlusTree::<8>::create(buffer_manager.clone(), graph_id)?;

        Self::write_header(
            &header_page,
            config.backend.header_kind(),
            trie.header_page_num(),
            postings.root_page(),
            term_stats.root_page_id.page_number,
            0,
            0,
        );

        Ok(Self {
            buffer_manager,
            graph_id,
            header_page_num,
            trie,
            postings,
            term_stats,
            config,
            target,
            write_lock: Mutex::new(()),
        })
    }

    /// Creates a `Bm25Index` and populates it using bottom-up B+Tree bulk loading for both
    /// the postings and term-stats trees (100%-dense, split-free, transactional).
    pub fn bulk_build<I>(
        buffer_manager: Arc<BufferManager>,
        graph_id: u32,
        target: IndexTarget,
        config: Bm25Config,
        documents: I,
    ) -> Result<(Self, Bm25BuildSummary)>
    where
        I: IntoIterator<Item = (u64, String)>,
    {
        config.validate()?;
        let header_page = buffer_manager.allocate_page(graph_id)?;
        let header_page_num = header_page.page_number();

        let trie = PagedTrie::create(buffer_manager.clone(), graph_id)?;

        let mut posting_records: Vec<Record<14>> = Vec::new();
        // Provisional term interning: each unique token gets a dense index on first sight.
        // Final trie ids are assigned once per term after the scan, in sorted token order,
        // so term-id assignment (and thus the canonical score summation order) is
        // reproducible across builds of the same corpus, with one trie insert per term
        // instead of one per (document, term) posting.
        let mut token_ids: HashMap<String, u32> = HashMap::new();
        let mut tokens: Vec<String> = Vec::new();
        let mut dfs: Vec<u32> = Vec::new();
        // provisional term index -> (max_tf, min_doc_len)
        let mut bounds: Vec<(u16, u16)> = Vec::new();
        let mut doc_count: u64 = 0;
        let mut total_tokens: u64 = 0;
        let mut scratch = AnalyzeScratch::default();

        for (entity_id, text) in documents {
            let (doc_len_raw, counts) = Self::analyze_text_scratch(&config, &text, &mut scratch);
            if doc_len_raw == 0 || counts.is_empty() {
                continue;
            }
            let doc_len = doc_len_raw.min(u16::MAX as usize) as u16;
            doc_count += 1;
            total_tokens = total_tokens.saturating_add(doc_len as u64);

            for (token, count) in counts {
                let tf = (*count).min(u16::MAX as usize) as u16;
                let prov = match token_ids.get(token) {
                    Some(&p) => p,
                    None => {
                        let p = tokens.len() as u32;
                        token_ids.insert(token.clone(), p);
                        tokens.push(token.clone());
                        dfs.push(0);
                        bounds.push((tf, doc_len));
                        p
                    }
                };
                dfs[prov as usize] += 1;
                let (max_tf, min_len) = &mut bounds[prov as usize];
                if tf > *max_tf {
                    *max_tf = tf;
                }
                if doc_len < *min_len {
                    *min_len = doc_len;
                }
                posting_records.push(encode_bm25_posting(prov, entity_id, tf, doc_len));
            }
        }

        // Keep trie's own header stats consistent for inspection
        if doc_count > 0 {
            trie.adjust_stats(doc_count as i64, total_tokens as i64)?;
        }

        // Sorted token order -> deterministic final term ids; df was counted in memory.
        let mut order: Vec<u32> = (0..tokens.len() as u32).collect();
        order.sort_unstable_by(|&a, &b| tokens[a as usize].cmp(&tokens[b as usize]));
        let mut final_ids = vec![0u32; tokens.len()];
        let mut final_to_prov: HashMap<u32, u32> = HashMap::new();
        for prov in order {
            let p = prov as usize;
            let term_id = trie.insert_string_with_df(&tokens[p], dfs[p])?;
            final_ids[p] = term_id;
            final_to_prov.insert(term_id, prov);
        }
        for rec in &mut posting_records {
            let prov = u32::from_be_bytes(rec.0[0..4].try_into().unwrap());
            rec.0[0..4].copy_from_slice(&final_ids[prov as usize].to_be_bytes());
        }

        // Bottom-up bulk load postings sorted by (term_id, entity_id, ...)
        posting_records.sort_unstable();
        // Two values of one entity (a repeated key, possible in databases imported before I1)
        // can give the same posting: keep it once, and count it once in df (T2).
        let mut duplicate_terms: HashMap<u32, u32> = HashMap::new();
        posting_records.dedup_by(|a, b| {
            let dup = a == b;
            if dup {
                *duplicate_terms.entry(decode_bm25_posting(a).0).or_default() += 1;
            }
            dup
        });
        for (term_id, count) in duplicate_terms {
            let prov = final_to_prov[&term_id];
            for _ in 0..count {
                trie.decrement_doc_count(&tokens[prov as usize])?;
            }
        }
        let postings = match config.backend {
            Bm25Backend::Bpt => {
                let (tree, _) = BPlusTree::<14>::bulk_load_into_buffer_manager(
                    buffer_manager.clone(),
                    graph_id,
                    posting_records,
                )?;
                PostingsStore::Bpt(tree)
            }
            Bm25Backend::Blocks => {
                let tuples: Vec<(u32, u64, u16, u16)> =
                    posting_records.iter().map(decode_bm25_posting).collect();
                PostingsStore::Blocks(BlockStore::bulk_build(
                    buffer_manager.clone(),
                    graph_id,
                    &tuples,
                )?)
            }
        };

        // Bottom-up bulk load term_stats sorted by term_id
        let unique_terms = tokens.len() as u64;
        let mut stats_records: Vec<Record<8>> = bounds
            .into_iter()
            .enumerate()
            .map(|(p, (max_tf, min_len))| encode_term_stats(final_ids[p], max_tf, min_len))
            .collect();
        stats_records.sort_unstable();
        let (term_stats, _) = BPlusTree::<8>::bulk_load_into_buffer_manager(
            buffer_manager.clone(),
            graph_id,
            stats_records,
        )?;

        Self::write_header(
            &header_page,
            config.backend.header_kind(),
            trie.header_page_num(),
            postings.root_page(),
            term_stats.root_page_id.page_number,
            doc_count,
            total_tokens,
        );

        let idx = Self {
            buffer_manager,
            graph_id,
            header_page_num,
            trie,
            postings,
            term_stats,
            config,
            target,
            write_lock: Mutex::new(()),
        };
        let summary = Bm25BuildSummary {
            indexed_elements: doc_count,
            total_tokens,
            unique_terms,
        };
        Ok((idx, summary))
    }

    /// Opens an existing `Bm25Index` from its catalog descriptor [`SecondaryIndexMeta`].
    pub fn open_from_meta(
        buffer_manager: Arc<BufferManager>,
        graph_id: u32,
        meta: &SecondaryIndexMeta,
    ) -> Result<Self> {
        if meta.kind != IndexKind::Bm25 {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Expected BM25 index, got {}", meta.kind),
            ));
        }
        let config = Bm25Config::decode(&meta.config)?;
        let header_page = buffer_manager.get_page(PageId::new(graph_id, meta.root_page))?;
        let (backend, trie_page, postings_root, term_stats_root) = {
            let hdr = header_page.read();
            if hdr[HDR_MAGIC..HDR_MAGIC + 4] != BM25_MAGIC {
                return Err(DatabaseError::InvalidNodeFormat(
                    header_page.page_id(),
                    "Invalid BM25 header magic".into(),
                ));
            }
            let ver = u32::from_le_bytes(hdr[HDR_VERSION..HDR_VERSION + 4].try_into().unwrap());
            if ver != BM25_HEADER_VERSION {
                return Err(DatabaseError::InvalidNodeFormat(
                    header_page.page_id(),
                    format!("Unsupported BM25 header version: {}", ver),
                ));
            }
            let backend =
                Bm25Backend::from_header_kind(hdr[HDR_BACKEND_KIND]).ok_or_else(|| {
                    DatabaseError::InvalidNodeFormat(
                        header_page.page_id(),
                        format!("Unsupported BM25 backend kind: {}", hdr[HDR_BACKEND_KIND]),
                    )
                })?;
            let trie_p = u32::from_le_bytes(
                hdr[HDR_TRIE_HEADER_PAGE..HDR_TRIE_HEADER_PAGE + 4]
                    .try_into()
                    .unwrap(),
            );
            let post_p = u32::from_le_bytes(
                hdr[HDR_POSTINGS_ROOT_PAGE..HDR_POSTINGS_ROOT_PAGE + 4]
                    .try_into()
                    .unwrap(),
            );
            let stats_p = u32::from_le_bytes(
                hdr[HDR_TERM_STATS_ROOT_PAGE..HDR_TERM_STATS_ROOT_PAGE + 4]
                    .try_into()
                    .unwrap(),
            );
            (backend, trie_p, post_p, stats_p)
        };

        let trie = PagedTrie::open(buffer_manager.clone(), graph_id, trie_page)?;
        let postings = match backend {
            Bm25Backend::Bpt => PostingsStore::Bpt(BPlusTree::<14>::open(
                buffer_manager.clone(),
                PageId::new(graph_id, postings_root),
            )),
            Bm25Backend::Blocks => PostingsStore::Blocks(BlockStore::open(
                buffer_manager.clone(),
                graph_id,
                postings_root,
            )),
        };
        let term_stats = BPlusTree::<8>::open(
            buffer_manager.clone(),
            PageId::new(graph_id, term_stats_root),
        );

        Ok(Self {
            buffer_manager,
            graph_id,
            header_page_num: meta.root_page,
            trie,
            postings,
            term_stats,
            config,
            target: meta.target,
            write_lock: Mutex::new(()),
        })
    }

    fn write_header(
        header_page: &PageGuard,
        backend_kind: u8,
        trie_header_page: u32,
        postings_root_page: u32,
        term_stats_root_page: u32,
        doc_count: u64,
        total_tokens: u64,
    ) {
        let mut hdr = header_page.write();
        hdr.fill(0);
        hdr[HDR_MAGIC..HDR_MAGIC + 4].copy_from_slice(&BM25_MAGIC);
        hdr[HDR_VERSION..HDR_VERSION + 4].copy_from_slice(&BM25_HEADER_VERSION.to_le_bytes());
        hdr[HDR_BACKEND_KIND] = backend_kind;
        hdr[HDR_TRIE_HEADER_PAGE..HDR_TRIE_HEADER_PAGE + 4]
            .copy_from_slice(&trie_header_page.to_le_bytes());
        hdr[HDR_POSTINGS_ROOT_PAGE..HDR_POSTINGS_ROOT_PAGE + 4]
            .copy_from_slice(&postings_root_page.to_le_bytes());
        hdr[HDR_TERM_STATS_ROOT_PAGE..HDR_TERM_STATS_ROOT_PAGE + 4]
            .copy_from_slice(&term_stats_root_page.to_le_bytes());
        hdr[HDR_DOC_COUNT..HDR_DOC_COUNT + 8].copy_from_slice(&doc_count.to_le_bytes());
        hdr[HDR_TOTAL_TOKENS..HDR_TOTAL_TOKENS + 8].copy_from_slice(&total_tokens.to_le_bytes());
    }

    pub fn root_page(&self) -> u32 {
        self.header_page_num
    }

    /// Returns `(doc_count, total_tokens)` from the persistent header page.
    pub fn corpus_stats(&self) -> Result<(u64, u64)> {
        let hdr_page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, self.header_page_num))?;
        let hdr = hdr_page.read();
        let docs = u64::from_le_bytes(hdr[HDR_DOC_COUNT..HDR_DOC_COUNT + 8].try_into().unwrap());
        let toks = u64::from_le_bytes(
            hdr[HDR_TOTAL_TOKENS..HDR_TOTAL_TOKENS + 8]
                .try_into()
                .unwrap(),
        );
        Ok((docs, toks))
    }

    fn adjust_corpus_stats(&self, delta_docs: i64, delta_tokens: i64) -> Result<()> {
        let hdr_page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, self.header_page_num))?;
        let mut hdr = hdr_page.write();
        let docs = u64::from_le_bytes(hdr[HDR_DOC_COUNT..HDR_DOC_COUNT + 8].try_into().unwrap());
        let toks = u64::from_le_bytes(
            hdr[HDR_TOTAL_TOKENS..HDR_TOTAL_TOKENS + 8]
                .try_into()
                .unwrap(),
        );
        let new_docs = if delta_docs >= 0 {
            docs.saturating_add(delta_docs as u64)
        } else {
            docs.saturating_sub(delta_docs.unsigned_abs())
        };
        let new_toks = if delta_tokens >= 0 {
            toks.saturating_add(delta_tokens as u64)
        } else {
            toks.saturating_sub(delta_tokens.unsigned_abs())
        };
        hdr[HDR_DOC_COUNT..HDR_DOC_COUNT + 8].copy_from_slice(&new_docs.to_le_bytes());
        hdr[HDR_TOTAL_TOKENS..HDR_TOTAL_TOKENS + 8].copy_from_slice(&new_toks.to_le_bytes());
        Ok(())
    }

    /// Analyzes `text` according to `config` (tokenize -> normalize -> filter stopwords),
    /// returning `(total_kept_tokens, term_frequencies)`.
    fn analyze_text(config: &Bm25Config, text: &str) -> (usize, HashMap<String, usize>) {
        let mut scratch = AnalyzeScratch::default();
        let (total, _) = Self::analyze_text_scratch(config, text, &mut scratch);
        (total, scratch.counts)
    }

    /// [`Self::analyze_text`] reusing `scratch`'s token and count buffers across calls
    /// (the bulk-build scan path). The returned map borrows the scratch and is valid until
    /// the next call.
    fn analyze_text_scratch<'a>(
        config: &Bm25Config,
        text: &str,
        scratch: &'a mut AnalyzeScratch,
    ) -> (usize, &'a HashMap<String, usize>) {
        config.tokenize.tokenize_into(text, &mut scratch.tokens);
        scratch.counts.clear();
        let mut total = 0usize;
        for raw in &scratch.tokens {
            let norm = config.normalize.normalize(raw);
            if norm.is_empty() || config.is_stopword(&norm) {
                continue;
            }
            // Stemming applies to kept tokens only, after stopword filtering (stopword
            // lists hold unstemmed forms), symmetrically at index and query time.
            let term = config.stemmer.stem(&norm);
            total += 1;
            *scratch.counts.entry(term).or_insert(0) += 1;
        }
        (total, &scratch.counts)
    }

    fn get_term_stats(&self, term_id: u32) -> Result<Option<(u16, u16)>> {
        let min = encode_term_stats(term_id, 0, 0);
        let max = encode_term_stats(term_id, u16::MAX, u16::MAX);
        let mut iter = self.term_stats.get_range(&min, &max)?;
        if let Some(rec_res) = iter.next() {
            let rec = rec_res?;
            let (_, max_tf, min_len) = decode_term_stats(&rec);
            return Ok(Some((max_tf, min_len)));
        }
        Ok(None)
    }

    fn upsert_term_stats(&self, term_id: u32, tf: u16, doc_len: u16) -> Result<()> {
        if let Some((old_max_tf, old_min_len)) = self.get_term_stats(term_id)? {
            let new_max_tf = old_max_tf.max(tf);
            let new_min_len = old_min_len.min(doc_len);
            if new_max_tf != old_max_tf || new_min_len != old_min_len {
                let old_rec = encode_term_stats(term_id, old_max_tf, old_min_len);
                self.term_stats.delete(&old_rec)?;
                let new_rec = encode_term_stats(term_id, new_max_tf, new_min_len);
                self.term_stats.insert(&new_rec)?;
            }
        } else {
            let new_rec = encode_term_stats(term_id, tf, doc_len);
            self.term_stats.insert(&new_rec)?;
        }
        Ok(())
    }

    /// Indexes a single property `value` for `entity_id`. Non-string values are ignored.
    pub fn index_value(&self, entity_id: u64, value: &Value) -> Result<usize> {
        let Value::String(text) = value else {
            return Ok(0);
        };
        self.index_str(entity_id, text)
    }

    /// Incrementally indexes a string property for `entity_id` inside the current transaction.
    pub fn index_str(&self, entity_id: u64, text: &str) -> Result<usize> {
        let (total_tokens, counts) = Self::analyze_text(&self.config, text);
        if total_tokens == 0 || counts.is_empty() {
            return Ok(0);
        }

        let _guard = self.write_lock.lock().unwrap();
        let doc_len = total_tokens.min(u16::MAX as usize) as u16;
        let unique_terms = counts.len();

        // Sorted token order: new term ids do not depend on HashMap iteration order.
        let mut sorted_counts: Vec<(String, usize)> = counts.into_iter().collect();
        sorted_counts.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for (token, count) in sorted_counts {
            let tf = count.min(u16::MAX as usize) as u16;
            let term_id = self.trie.insert_string(&token)?;
            if !self
                .postings
                .insert_posting(term_id, entity_id, tf, doc_len)?
            {
                // The entity already has this exact posting (another value of a repeated key):
                // df counts postings, so undo the increment (T2).
                self.trie.decrement_doc_count(&token)?;
            }
            self.upsert_term_stats(term_id, tf, doc_len)?;
        }

        self.adjust_corpus_stats(1, doc_len as i64)?;
        self.trie.adjust_stats(1, doc_len as i64)?;
        Ok(unique_terms)
    }

    /// Number of indexed documents containing `term` (an analyzed token), or 0 if none.
    pub fn doc_frequency(&self, term: &str) -> Result<u32> {
        Ok(self.trie.find_exact(term)?.map_or(0, |(_, df)| df))
    }

    /// Removes a previously indexed property `value` for `entity_id`. `reclaim` provides the
    /// catalog's page allocator so the blocks backend can free emptied block pages.
    pub fn remove_value(
        &self,
        entity_id: u64,
        value: &Value,
        reclaim: &PageReclaim<'_>,
    ) -> Result<usize> {
        let Value::String(text) = value else {
            return Ok(0);
        };
        self.remove_str(entity_id, text, reclaim)
    }

    /// Removes a previously indexed string property for `entity_id` inside the current transaction.
    pub fn remove_str(
        &self,
        entity_id: u64,
        text: &str,
        reclaim: &PageReclaim<'_>,
    ) -> Result<usize> {
        let (total_tokens, counts) = Self::analyze_text(&self.config, text);
        if total_tokens == 0 || counts.is_empty() {
            return Ok(0);
        }

        let _guard = self.write_lock.lock().unwrap();
        let doc_len = total_tokens.min(u16::MAX as usize) as u16;
        let mut removed = 0usize;

        for (token, count) in counts {
            let tf = count.min(u16::MAX as usize) as u16;
            // Only a posting that was really there counts toward df (T2).
            if self.trie.remove_posting_with(&token, |term_id| {
                self.postings
                    .remove_posting(term_id, entity_id, tf, doc_len, reclaim)
            })? {
                removed += 1;
            }
        }

        if removed > 0 {
            self.adjust_corpus_stats(-1, -(doc_len as i64))?;
            self.trie.adjust_stats(-1, -(doc_len as i64))?;
        }
        Ok(removed)
    }

    /// Executes exact Top-K BM25 retrieval using MaxScore pruning (or direct seeking on selective filters).
    ///
    /// Returns up to `top_k` hits ordered by `(score DESC, entity_id ASC)`.
    pub fn search_top_k(
        &self,
        query: &str,
        top_k: usize,
        k1_override: Option<f64>,
        b_override: Option<f64>,
        filter: &EntityFilter,
    ) -> Result<Vec<Bm25SearchHit>> {
        self.search_top_k_with_cancel(query, top_k, k1_override, b_override, filter, None)
    }

    /// Cancellable variant of [`Bm25Index::search_top_k`].
    pub fn search_top_k_with_cancel(
        &self,
        query: &str,
        top_k: usize,
        k1_override: Option<f64>,
        b_override: Option<f64>,
        filter: &EntityFilter,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Bm25SearchHit>> {
        if cancel.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
            return Err(DatabaseError::Interrupted);
        }
        if top_k == 0 {
            return Ok(Vec::new());
        }

        let prepared = self.prepare_query(query, k1_override, b_override)?;
        if prepared.terms.is_empty() {
            return Ok(Vec::new());
        }

        let cursors = self.build_cursors(&prepared, cancel)?;
        let raw = maxscore_top_k_with_cancel(cursors, top_k, filter, cancel)?;
        Ok(raw
            .into_iter()
            .map(|(score, entity_id)| Bm25SearchHit { entity_id, score })
            .collect())
    }

    /// Executes exact BM25 retrieval of **all** hits scoring above a fixed floor,
    /// ordered by `(score DESC, entity_id ASC)`.
    ///
    /// `inclusive` selects `score >= threshold` instead of `score > threshold`. Uses the
    /// same guaranteed-upper-bound MaxScore pruning as [`Self::search_top_k`], with the
    /// floor as a static threshold. Backs the `WHERE BM25_SCORE(...) > t` optimizer rewrite.
    pub fn search_above_threshold(
        &self,
        query: &str,
        threshold: f64,
        inclusive: bool,
        k1_override: Option<f64>,
        b_override: Option<f64>,
        filter: &EntityFilter,
    ) -> Result<Vec<Bm25SearchHit>> {
        self.search_above_threshold_with_cancel(
            query,
            threshold,
            inclusive,
            k1_override,
            b_override,
            filter,
            None,
        )
    }

    /// Cancellable variant of [`Bm25Index::search_above_threshold`].
    #[allow(clippy::too_many_arguments)]
    pub fn search_above_threshold_with_cancel(
        &self,
        query: &str,
        threshold: f64,
        inclusive: bool,
        k1_override: Option<f64>,
        b_override: Option<f64>,
        filter: &EntityFilter,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Bm25SearchHit>> {
        if cancel.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
            return Err(DatabaseError::Interrupted);
        }
        let prepared = self.prepare_query(query, k1_override, b_override)?;
        if prepared.terms.is_empty() {
            return Ok(Vec::new());
        }
        let cursors = self.build_cursors(&prepared, cancel)?;
        let raw =
            maxscore_above_threshold_with_cancel(cursors, threshold, inclusive, filter, cancel)?;
        Ok(raw
            .into_iter()
            .map(|(score, entity_id)| Bm25SearchHit { entity_id, score })
            .collect())
    }

    /// Cancellable exact Top-K BM25 retrieval with a minimum score floor `(threshold, inclusive)`.
    ///
    /// Starts MaxScore's pruning threshold at `threshold` and continues raising it as better
    /// hits fill the `top_k` heap — avoiding full-corpus materialization for
    /// `WHERE BM25_SCORE(...) > t ORDER BY ... DESC LIMIT k`.
    #[allow(clippy::too_many_arguments)]
    pub fn search_top_k_above_threshold_with_cancel(
        &self,
        query: &str,
        top_k: usize,
        threshold: f64,
        inclusive: bool,
        k1_override: Option<f64>,
        b_override: Option<f64>,
        filter: &EntityFilter,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Bm25SearchHit>> {
        if cancel.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
            return Err(DatabaseError::Interrupted);
        }
        if top_k == 0 {
            return Ok(Vec::new());
        }
        let prepared = self.prepare_query(query, k1_override, b_override)?;
        if prepared.terms.is_empty() {
            return Ok(Vec::new());
        }
        let cursors = self.build_cursors(&prepared, cancel)?;
        let raw = maxscore_top_k_with_floor_and_cancel(
            cursors,
            top_k,
            Some((threshold, inclusive)),
            filter,
            cancel,
        )?;
        Ok(raw
            .into_iter()
            .map(|(score, entity_id)| Bm25SearchHit { entity_id, score })
            .collect())
    }

    /// One posting cursor per prepared term, in canonical `term_id` order, over either
    /// postings backend.
    fn build_cursors(
        &self,
        prepared: &PreparedQuery,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Bm25Cursor>> {
        let mut cursors = Vec::with_capacity(prepared.terms.len());
        for t in &prepared.terms {
            if cancel.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
                return Err(DatabaseError::Interrupted);
            }
            let cursor = match &self.postings {
                PostingsStore::Bpt(tree) => {
                    let min_rec = encode_bm25_posting(t.term_id, 0, 0, 0);
                    let max_rec = encode_bm25_posting(t.term_id, MAX_ENTITY_ID, u16::MAX, u16::MAX);
                    let iter = tree.get_range(&min_rec, &max_rec)?;
                    Bm25Cursor::Bpt(BptBm25Cursor::new(
                        t.term_id,
                        iter,
                        t.idf_weight,
                        prepared.scoring,
                        t.upper_bound,
                    )?)
                }
                PostingsStore::Blocks(store) => Bm25Cursor::Blocks(BmwBm25Cursor::new(
                    store,
                    t.term_id,
                    t.idf_weight,
                    prepared.scoring,
                    t.upper_bound,
                )?),
            };
            cursors.push(cursor);
        }
        Ok(cursors)
    }

    /// Analyzes `query` with this index's configuration and resolves its terms against the
    /// vocabulary, snapshotting corpus statistics and validating `k1`/`b` overrides.
    ///
    /// The returned terms are in ascending `term_id` order (the canonical summation order)
    /// and empty when the corpus is empty or no query term is indexed. Preparation does the
    /// vocabulary walks and IDF/upper-bound computation once so repeated per-entity scoring
    /// only pays posting probes.
    pub fn prepare_query(
        &self,
        query: &str,
        k1_override: Option<f64>,
        b_override: Option<f64>,
    ) -> Result<PreparedQuery> {
        let k1 = k1_override.unwrap_or(self.config.k1);
        let b = b_override.unwrap_or(self.config.b);
        validate_k1_b(k1, b)?;

        let (doc_count, total_tokens) = self.corpus_stats()?;
        if doc_count == 0 || total_tokens == 0 {
            return Ok(PreparedQuery {
                terms: Vec::new(),
                k1,
                b,
                avgdl: 0.0,
                scoring: Bm25Scoring::new(0.0, k1, b),
            });
        }
        let avgdl = (total_tokens as f64) / (doc_count as f64);
        let scoring = Bm25Scoring::new(avgdl, k1, b);

        let (_, query_terms) = Self::analyze_text(&self.config, query);
        let mut terms = Vec::with_capacity(query_terms.len());
        for (term, qtf) in query_terms {
            let Some((term_id, df)) = self.trie.find_exact(&term)? else {
                continue;
            };
            if df == 0 {
                continue;
            }
            let idf_weight = bm25_idf(doc_count, df) * (qtf as f64);
            if idf_weight <= 0.0 {
                continue;
            }
            let (max_tf, min_len) = self.get_term_stats(term_id)?.unwrap_or((u16::MAX, 1));
            let upper_bound = idf_weight * scoring.tf_norm(max_tf, min_len.max(1));
            terms.push(PreparedTerm {
                term_id,
                idf_weight,
                upper_bound,
            });
        }
        terms.sort_unstable_by_key(|t| t.term_id);
        Ok(PreparedQuery {
            terms,
            k1,
            b,
            avgdl,
            scoring,
        })
    }

    /// The exact BM25 score of one entity under a [`PreparedQuery`], summing term
    /// contributions in the canonical ascending `term_id` order. Returns `0.0` when the
    /// entity matches no query term (including when it is not in the index at all).
    ///
    /// Bit-identical to the score [`Self::search_top_k`] and [`Self::score_entities`]
    /// give for the same entity and query parameters.
    pub fn score_entity_prepared(&self, prepared: &PreparedQuery, entity_id: u64) -> Result<f64> {
        let mut score = 0.0f64;
        for t in &prepared.terms {
            if let Some((tf, doc_len)) = self.postings.get_posting(t.term_id, entity_id)? {
                score += t.idf_weight * prepared.scoring.tf_norm(tf, doc_len);
            }
        }
        Ok(score)
    }

    /// Whether `value` is a string this index would hold postings for: a non-empty analyzed
    /// token list under the index's own normalization, tokenization and stopwords. Documents
    /// with no kept tokens are never indexed (`index_str` skips them), so under the live
    /// index-sync invariant this decides between "score 0" and "not in the index".
    pub fn has_indexable_content(&self, value: &Value) -> bool {
        let Value::String(text) = value else {
            return false;
        };
        let (total_tokens, counts) = Self::analyze_text(&self.config, text);
        total_tokens > 0 && !counts.is_empty()
    }

    /// The exact BM25 score of `query` for each of `entity_ids`, as [`Self::search_top_k`]
    /// would compute it; entities that match no query term are left out (score 0). Each
    /// (term, entity) pair is one B+Tree probe, for filling in the scores of hybrid hits the
    /// sparse branch did not return (T6).
    pub fn score_entities(
        &self,
        query: &str,
        entity_ids: &[u64],
        k1_override: Option<f64>,
        b_override: Option<f64>,
    ) -> Result<HashMap<u64, f64>> {
        let mut scores = HashMap::new();
        if entity_ids.is_empty() {
            return Ok(scores);
        }
        let prepared = self.prepare_query(query, k1_override, b_override)?;
        // Ascending term_id order: the canonical summation order shared with MaxScore.
        for t in &prepared.terms {
            for &eid in entity_ids {
                if let Some((tf, doc_len)) = self.postings.get_posting(t.term_id, eid)? {
                    *scores.entry(eid).or_insert(0.0) +=
                        t.idf_weight * prepared.scoring.tf_norm(tf, doc_len);
                }
            }
        }
        Ok(scores)
    }

    /// Every page the index owns, as [`Self::free_all_pages`] frees.
    pub fn owned_pages(&self) -> Result<Vec<u32>> {
        let mut pages = self.trie.collect_all_pages()?;
        pages.extend(self.postings.collect_all_pages()?);
        pages.extend(self.term_stats.collect_all_pages()?);
        pages.push(self.header_page_num);
        Ok(pages)
    }

    /// Checks that every term's document frequency equals its number of postings (T2).
    pub fn check_doc_frequencies(&self) -> Result<()> {
        crate::storage::text_search::index::check_df(
            self.trie.list_entries()?,
            &self.postings.all_posting_records()?,
            "BM25",
        )
    }

    /// Exact per-term `(max_tf, min_doc_len)` recomputed from a full postings scan, over
    /// either backend. The source of truth for [`Self::rebuild_term_stats`].
    pub fn compute_term_bounds(&self) -> Result<HashMap<u32, (u16, u16)>> {
        let mut bounds: HashMap<u32, (u16, u16)> = HashMap::new();
        for posting in self.postings.scan_postings()? {
            let (term_id, _, tf, doc_len) = posting?;
            bounds
                .entry(term_id)
                .and_modify(|(max_tf, min_len)| {
                    if tf > *max_tf {
                        *max_tf = tf;
                    }
                    if doc_len < *min_len {
                        *min_len = doc_len;
                    }
                })
                .or_insert((tf, doc_len));
        }
        Ok(bounds)
    }

    /// Rebuilds the term-stats tree (`max_tf`, `min_doc_len` per term) from one full postings
    /// pass, restoring tight MaxScore upper bounds: incremental updates only ever loosen them
    /// (a delete cannot know the new extremum without a scan). Returns the number of terms.
    ///
    /// The new tree is bulk-loaded and the header's stats-root pointer updated in place, all
    /// through the buffer manager — the caller must hold a write transaction so every page
    /// write is journaled. The catalog then reopens the index from the header and reclaims the
    /// old stats pages (see `GraphCatalog::refresh_bm25_stats`).
    pub fn rebuild_term_stats(&self) -> Result<u64> {
        let _guard = self.write_lock.lock().unwrap();
        let bounds = self.compute_term_bounds()?;
        let count = bounds.len() as u64;
        let mut records: Vec<Record<8>> = bounds
            .into_iter()
            .map(|(tid, (max_tf, min_len))| encode_term_stats(tid, max_tf, min_len))
            .collect();
        records.sort_unstable();
        let new_stats = if records.is_empty() {
            BPlusTree::<8>::create(self.buffer_manager.clone(), self.graph_id)?
        } else {
            let (tree, _) = BPlusTree::<8>::bulk_load_into_buffer_manager(
                self.buffer_manager.clone(),
                self.graph_id,
                records,
            )?;
            tree
        };

        let (doc_count, total_tokens) = self.corpus_stats()?;
        let header_page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, self.header_page_num))?;
        Self::write_header(
            &header_page,
            self.postings.backend().header_kind(),
            self.trie.header_page_num(),
            self.postings.root_page(),
            new_stats.root_page_id.page_number,
            doc_count,
            total_tokens,
        );
        Ok(count)
    }

    /// Reclaims all pages belonging to the BM25 header, trie dictionary, postings tree,
    /// and term-stats tree back to `page_allocator`.
    pub fn free_all_pages(
        &self,
        page_allocator: &PageAllocator,
        catalog_root: &PageGuard,
    ) -> Result<usize> {
        let mut freed = self.trie.free_all_pages(page_allocator, catalog_root)?;
        for pg in self.postings.collect_all_pages()? {
            page_allocator.free_page(pg, catalog_root)?;
            freed += 1;
        }
        for pg in self.term_stats.collect_all_pages()? {
            page_allocator.free_page(pg, catalog_root)?;
            freed += 1;
        }
        page_allocator.free_page(self.header_page_num, catalog_root)?;
        freed += 1;
        Ok(freed)
    }
}

/// Live [`SecondaryIndex`] hook that keeps a [`Bm25Index`] incrementally synchronized with
/// graph mutations inside the same page-level write transaction.
#[derive(Debug)]
pub struct Bm25IndexHook {
    meta: SecondaryIndexMeta,
    index: Arc<Bm25Index>,
}

impl Bm25IndexHook {
    pub fn new(meta: SecondaryIndexMeta, index: Arc<Bm25Index>) -> Self {
        Self { meta, index }
    }

    pub fn index(&self) -> &Arc<Bm25Index> {
        &self.index
    }
}

impl SecondaryIndex for Bm25IndexHook {
    fn meta(&self) -> &SecondaryIndexMeta {
        &self.meta
    }

    fn on_event(&self, event: &MutationEvent, catalog: &GraphCatalog) -> Result<()> {
        let reclaim = PageReclaim {
            allocator: &catalog.page_allocator,
            catalog_root: &catalog.catalog_root,
        };
        match (self.meta.target, event) {
            (
                IndexTarget::NodeProperty,
                MutationEvent::NodePropertySet {
                    node_id,
                    key,
                    old_value,
                    new_value,
                    ..
                },
            ) if key == &self.meta.key_or_label => {
                if let Some(old) = old_value {
                    self.index.remove_value(node_id.id, old, &reclaim)?;
                }
                self.index.index_value(node_id.id, new_value)?;
            }
            (
                IndexTarget::NodeProperty,
                MutationEvent::NodePropertyRemoved {
                    node_id,
                    key,
                    old_value,
                    ..
                },
            ) if key == &self.meta.key_or_label => {
                self.index.remove_value(node_id.id, old_value, &reclaim)?;
            }
            (
                IndexTarget::EdgeProperty,
                MutationEvent::EdgePropertySet {
                    edge_id,
                    key,
                    old_value,
                    new_value,
                    ..
                },
            ) if key == &self.meta.key_or_label => {
                if let Some(old) = old_value {
                    self.index.remove_value(edge_id.id, old, &reclaim)?;
                }
                self.index.index_value(edge_id.id, new_value)?;
            }
            (
                IndexTarget::EdgeProperty,
                MutationEvent::EdgePropertyRemoved {
                    edge_id,
                    key,
                    old_value,
                    ..
                },
            ) if key == &self.meta.key_or_label => {
                self.index.remove_value(edge_id.id, old_value, &reclaim)?;
            }
            _ => {}
        }
        Ok(())
    }
}
