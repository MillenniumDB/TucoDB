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
use crate::storage::sparse_search::cursor::{
    BptBm25Cursor, EntityFilter, MAX_ENTITY_ID, bm25_idf, bm25_tf_norm, decode_bm25_posting,
    encode_bm25_posting,
    maxscore_top_k_with_cancel,
};
use crate::storage::sparse_search::stopwords::StopwordList;
use crate::storage::text_search::normalize::NormalizeType;
use crate::storage::text_search::tokenize::TokenizeType;
use crate::storage::text_search::trie::PagedTrie;

const CONFIG_VERSION: u8 = 1;

const BM25_MAGIC: [u8; 4] = *b"BM25";
const BM25_HEADER_VERSION: u32 = 1;
const BACKEND_BPLUS_TREE: u8 = 1;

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
}

impl Default for Bm25Config {
    fn default() -> Self {
        Self {
            normalize: NormalizeType::default(),
            tokenize: TokenizeType::default(),
            stopwords: StopwordList::None,
            k1: DEFAULT_BM25_K1,
            b: DEFAULT_BM25_B,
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
        }
    }

    pub fn validate(&self) -> Result<()> {
        if !self.k1.is_finite() || self.k1 < 0.0 {
            return Err(DatabaseError::QueryExecution(format!(
                "BM25 k1 must be a finite number >= 0.0, got {}",
                self.k1
            )));
        }
        if !self.b.is_finite() || !(0.0..=1.0).contains(&self.b) {
            return Err(DatabaseError::QueryExecution(format!(
                "BM25 b must be a finite number in [0.0, 1.0], got {}",
                self.b
            )));
        }
        Ok(())
    }

    pub const CONFIG_MAGIC: [u8; 4] = *b"BM25";

    pub fn is_encoded_config(bytes: &[u8]) -> bool {
        bytes.len() >= 24 && bytes[0..4] == Self::CONFIG_MAGIC
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(24);
        out.extend_from_slice(&Self::CONFIG_MAGIC);
        out.push(CONFIG_VERSION);
        out.push(self.normalize as u8);
        out.push(self.tokenize as u8);
        out.push(self.stopwords as u8);
        out.extend_from_slice(&self.k1.to_le_bytes());
        out.extend_from_slice(&self.b.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 24 || bytes[0..4] != Self::CONFIG_MAGIC || bytes[4] != CONFIG_VERSION {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Invalid Bm25Config payload ({} bytes)", bytes.len()),
            ));
        }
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

/// A single entity hit returned by [`Bm25Index::search_top_k`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bm25SearchHit {
    /// 48-bit `NodeId` or `EdgeId` (depending on `meta.target`).
    pub entity_id: u64,
    /// BM25 relevance score (higher is better).
    pub score: f64,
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
/// - **Postings** (`BPlusTree<14>`): doc-ID ordered `(term_id, entity_id, tf, doc_len)` records.
#[derive(Debug)]
pub struct Bm25Index {
    buffer_manager: Arc<BufferManager>,
    graph_id: u32,
    header_page_num: u32,
    pub trie: PagedTrie,
    pub postings: BPlusTree<14>,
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
        let postings = BPlusTree::<14>::create(buffer_manager.clone(), graph_id)?;
        let term_stats = BPlusTree::<8>::create(buffer_manager.clone(), graph_id)?;

        Self::write_header(
            &header_page,
            trie.header_page_num(),
            postings.root_page_id.page_number,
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
        // term_id -> (max_tf, min_doc_len)
        let mut bounds_map: HashMap<u32, (u16, u16)> = HashMap::new();
        let mut doc_count: u64 = 0;
        let mut total_tokens: u64 = 0;

        for (entity_id, text) in documents {
            let (doc_len_raw, counts) = Self::analyze_text(&config, &text);
            if doc_len_raw == 0 || counts.is_empty() {
                continue;
            }
            let doc_len = doc_len_raw.min(u16::MAX as usize) as u16;
            doc_count += 1;
            total_tokens = total_tokens.saturating_add(doc_len as u64);

            for (token, count) in counts {
                let tf = count.min(u16::MAX as usize) as u16;
                let term_id = trie.insert_string(&token)?;
                posting_records.push(encode_bm25_posting(term_id, entity_id, tf, doc_len));
                bounds_map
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
        }

        // Keep trie's own header stats consistent for inspection
        if doc_count > 0 {
            trie.adjust_stats(doc_count as i64, total_tokens as i64)?;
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
        if !duplicate_terms.is_empty() {
            for (token, term_id, _) in trie.list_entries()? {
                for _ in 0..duplicate_terms.get(&term_id).copied().unwrap_or(0) {
                    trie.decrement_doc_count(&token)?;
                }
            }
        }
        let (postings, _) = BPlusTree::<14>::bulk_load_into_buffer_manager(
            buffer_manager.clone(),
            graph_id,
            posting_records,
        )?;

        // Bottom-up bulk load term_stats sorted by term_id
        let unique_terms = bounds_map.len() as u64;
        let mut stats_records: Vec<Record<8>> = bounds_map
            .into_iter()
            .map(|(tid, (max_tf, min_len))| encode_term_stats(tid, max_tf, min_len))
            .collect();
        stats_records.sort_unstable();
        let (term_stats, _) = BPlusTree::<8>::bulk_load_into_buffer_manager(
            buffer_manager.clone(),
            graph_id,
            stats_records,
        )?;

        Self::write_header(
            &header_page,
            trie.header_page_num(),
            postings.root_page_id.page_number,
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
        let (trie_page, postings_root, term_stats_root) = {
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
            let backend = hdr[HDR_BACKEND_KIND];
            if backend != BACKEND_BPLUS_TREE {
                return Err(DatabaseError::InvalidNodeFormat(
                    header_page.page_id(),
                    format!("Unsupported BM25 backend kind: {}", backend),
                ));
            }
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
            (trie_p, post_p, stats_p)
        };

        let trie = PagedTrie::open(buffer_manager.clone(), graph_id, trie_page)?;
        let postings = BPlusTree::<14>::open(
            buffer_manager.clone(),
            PageId::new(graph_id, postings_root),
        );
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
        hdr[HDR_BACKEND_KIND] = BACKEND_BPLUS_TREE;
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
        let raw_tokens = config.tokenize.tokenize(text);
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut total = 0usize;
        for raw in raw_tokens {
            let norm = config.normalize.normalize(&raw);
            if norm.is_empty() || config.is_stopword(&norm) {
                continue;
            }
            total += 1;
            *counts.entry(norm).or_insert(0) += 1;
        }
        (total, counts)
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

        for (token, count) in counts {
            let tf = count.min(u16::MAX as usize) as u16;
            let term_id = self.trie.insert_string(&token)?;
            let rec = encode_bm25_posting(term_id, entity_id, tf, doc_len);
            if !self.postings.insert(&rec)? {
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

    /// Removes a previously indexed property `value` for `entity_id`.
    pub fn remove_value(&self, entity_id: u64, value: &Value) -> Result<usize> {
        let Value::String(text) = value else {
            return Ok(0);
        };
        self.remove_str(entity_id, text)
    }

    /// Removes a previously indexed string property for `entity_id` inside the current transaction.
    pub fn remove_str(&self, entity_id: u64, text: &str) -> Result<usize> {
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
                    .delete(&encode_bm25_posting(term_id, entity_id, tf, doc_len))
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

        let k1 = k1_override.unwrap_or(self.config.k1);
        let b = b_override.unwrap_or(self.config.b);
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

        let (doc_count, total_tokens) = self.corpus_stats()?;
        if doc_count == 0 || total_tokens == 0 {
            return Ok(Vec::new());
        }
        let avgdl = (total_tokens as f64) / (doc_count as f64);

        let (_, query_terms) = Self::analyze_text(&self.config, query);
        if query_terms.is_empty() {
            return Ok(Vec::new());
        }

        let mut cursors = Vec::with_capacity(query_terms.len());
        for (term, qtf) in query_terms {
            if cancel.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
                return Err(DatabaseError::Interrupted);
            }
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
            let ub = idf_weight * bm25_tf_norm(max_tf, min_len.max(1), avgdl, k1, b);

            let min_rec = encode_bm25_posting(term_id, 0, 0, 0);
            let max_rec = encode_bm25_posting(term_id, MAX_ENTITY_ID, u16::MAX, u16::MAX);
            let iter = self.postings.get_range(&min_rec, &max_rec)?;
            cursors.push(BptBm25Cursor::new(
                term_id, iter, idf_weight, avgdl, k1, b, ub,
            )?);
        }

        let raw = maxscore_top_k_with_cancel(cursors, top_k, filter, cancel)?;
        Ok(raw
            .into_iter()
            .map(|(score, entity_id)| Bm25SearchHit { entity_id, score })
            .collect())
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
        let k1 = k1_override.unwrap_or(self.config.k1);
        let b = b_override.unwrap_or(self.config.b);
        let (doc_count, total_tokens) = self.corpus_stats()?;
        if doc_count == 0 || total_tokens == 0 {
            return Ok(scores);
        }
        let avgdl = (total_tokens as f64) / (doc_count as f64);
        let (_, query_terms) = Self::analyze_text(&self.config, query);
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
            for &eid in entity_ids {
                let min_rec = encode_bm25_posting(term_id, eid, 0, 0);
                let max_rec = encode_bm25_posting(term_id, eid, u16::MAX, u16::MAX);
                if let Some(rec) = self.postings.get_range(&min_rec, &max_rec)?.next() {
                    let (_, _, tf, doc_len) = decode_bm25_posting(&rec?);
                    *scores.entry(eid).or_insert(0.0) +=
                        idf_weight * bm25_tf_norm(tf, doc_len, avgdl, k1, b);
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
            &self.postings.all_records()?,
            "BM25",
        )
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

    fn on_event(&self, event: &MutationEvent, _catalog: &GraphCatalog) -> Result<()> {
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
                    self.index.remove_value(node_id.id, old)?;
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
                self.index.remove_value(node_id.id, old_value)?;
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
                    self.index.remove_value(edge_id.id, old)?;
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
                self.index.remove_value(edge_id.id, old_value)?;
            }
            _ => {}
        }
        Ok(())
    }
}
