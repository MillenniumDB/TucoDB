use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use crate::catalog::graph_catalog::GraphCatalog;
use crate::catalog::index_hook::{MutationEvent, SecondaryIndex};
use crate::catalog::page_allocator::PageAllocator;
use crate::catalog::stats::{IndexKind, IndexTarget, SecondaryIndexMeta};
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::{BPlusTree, Record};
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PageGuard, PageId};
use crate::storage::text_search::normalize::NormalizeType;
use crate::storage::text_search::tokenize::TokenizeType;
use crate::storage::text_search::trie::{PagedTrie, SearchType};

const CONFIG_VERSION: u8 = 1;
const MAX_ENTITY_ID: u64 = 0x0000_FFFF_FFFF_FFFF;

/// Persistent configuration stored inside [`SecondaryIndexMeta::config`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextIndexConfig {
    pub normalize: NormalizeType,
    pub tokenize: TokenizeType,
}

impl TextIndexConfig {
    pub fn new(normalize: NormalizeType, tokenize: TokenizeType) -> Self {
        Self {
            normalize,
            tokenize,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        vec![CONFIG_VERSION, self.normalize as u8, self.tokenize as u8]
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 3 || bytes[0] != CONFIG_VERSION {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Invalid TextIndexConfig payload ({} bytes)", bytes.len()),
            ));
        }
        let normalize = NormalizeType::from_u8(bytes[1]).ok_or_else(|| {
            DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Unknown NormalizeType byte: {}", bytes[1]),
            )
        })?;
        let tokenize = TokenizeType::from_u8(bytes[2]).ok_or_else(|| {
            DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Unknown TokenizeType byte: {}", bytes[2]),
            )
        })?;
        Ok(Self {
            normalize,
            tokenize,
        })
    }
}

/// Summary returned after building/populating a text index.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextIndexBuildSummary {
    pub indexed_elements: u64,
    pub indexed_tokens: u64,
}

/// How multi-token queries combine per-token matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TokenMatch {
    /// Every distinct query token must match (intersection / AND, default).
    #[default]
    All,
    /// Any query token may match (union / OR), ranked by matched token count first.
    Any,
}

impl TokenMatch {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Any => "any",
        }
    }
}

impl fmt::Display for TokenMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// A single entity hit returned by [`TextIndex::search`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSearchHit {
    /// 48-bit `NodeId` or `EdgeId` (depending on `meta.target`).
    pub entity_id: u64,
    /// Lower is better (`0` = best exact phrase match, `u32::MAX` = worst).
    pub score: u32,
    /// Total edit distance across matched query tokens (`0` = exact / error-free prefix).
    pub errors: u32,
    /// Number of distinct query tokens matched.
    pub matched_tokens: u32,
}

/// Computes the B+Tree relevance score in `[0, u32::MAX]` where `0` is the best score
/// (all tokens of the indexed property matched, i.e. `token_count == total_tokens`).
#[inline]
pub fn compute_token_score(token_count: usize, total_tokens: usize) -> u32 {
    if total_tokens == 0 || token_count >= total_tokens {
        return 0;
    }
    let ratio = (token_count as f64) / (total_tokens as f64);
    u32::MAX - (ratio * (u32::MAX as f64)).round() as u32
}

/// Encodes `(trie_id: 4B BE, score: 4B BE, entity_id: 6B BE)` into a 14-byte B+Tree record.
#[inline]
fn encode_bpt_record(trie_id: u32, score: u32, entity_id: u64) -> Record<14> {
    let mut bytes = [0u8; 14];
    bytes[0..4].copy_from_slice(&trie_id.to_be_bytes());
    bytes[4..8].copy_from_slice(&score.to_be_bytes());
    bytes[8] = ((entity_id >> 40) & 0xFF) as u8;
    bytes[9] = ((entity_id >> 32) & 0xFF) as u8;
    bytes[10] = ((entity_id >> 24) & 0xFF) as u8;
    bytes[11] = ((entity_id >> 16) & 0xFF) as u8;
    bytes[12] = ((entity_id >> 8) & 0xFF) as u8;
    bytes[13] = (entity_id & 0xFF) as u8;
    Record::new(bytes)
}

/// Decodes `(trie_id, score, entity_id)` from a 14-byte B+Tree record.
#[inline]
fn decode_bpt_record(rec: &Record<14>) -> (u32, u32, u64) {
    let b = rec.as_bytes();
    let trie_id = u32::from_be_bytes(b[0..4].try_into().unwrap());
    let score = u32::from_be_bytes(b[4..8].try_into().unwrap());
    let entity_id = ((b[8] as u64) << 40)
        | ((b[9] as u64) << 32)
        | ((b[10] as u64) << 24)
        | ((b[11] as u64) << 16)
        | ((b[12] as u64) << 8)
        | (b[13] as u64);
    (trie_id, score, entity_id)
}

/// Single-file persistent text search index combining a [`PagedTrie`] (normalized tokens)
/// with a prefix-compressed [`BPlusTree<14>`] (`(trie_id, score, entity_id)`).
#[derive(Debug)]
pub struct TextIndex {
    pub trie: PagedTrie,
    pub bpt: BPlusTree<14>,
    pub config: TextIndexConfig,
    pub target: IndexTarget,
}

impl TextIndex {
    /// Creates a brand new empty `TextIndex` inside `graph_id`'s single `.db` file.
    pub fn create(
        buffer_manager: Arc<BufferManager>,
        graph_id: u32,
        target: IndexTarget,
        config: TextIndexConfig,
    ) -> Result<Self> {
        let trie = PagedTrie::create(buffer_manager.clone(), graph_id)?;
        let bpt = BPlusTree::<14>::create(buffer_manager, graph_id)?;
        Ok(Self {
            trie,
            bpt,
            config,
            target,
        })
    }

    /// Bulk-builds a `TextIndex` from an iterator of `(entity_id, text)` pairs using
    /// bottom-up B+Tree bulk loading so its leaves are 100%-dense, prefix-compressed, and
    /// strictly ordered, with one trie insert per unique term.
    pub fn bulk_build<I>(
        buffer_manager: Arc<BufferManager>,
        graph_id: u32,
        target: IndexTarget,
        config: TextIndexConfig,
        documents: I,
    ) -> Result<(Self, TextIndexBuildSummary)>
    where
        I: IntoIterator<Item = (u64, String)>,
    {
        let trie = PagedTrie::create(buffer_manager.clone(), graph_id)?;

        let mut token_ids: HashMap<String, u32> = HashMap::new();
        let mut tokens: Vec<String> = Vec::new();
        let mut dfs: Vec<u32> = Vec::new();
        let mut raw_records: Vec<Record<14>> = Vec::new();
        let mut indexed_elements: u64 = 0;
        let mut indexed_tokens: u64 = 0;
        let mut tok_buf: Vec<String> = Vec::new();
        let mut counts: HashMap<String, usize> = HashMap::new();

        for (entity_id, text) in documents {
            config.tokenize.tokenize_into(&text, &mut tok_buf);
            counts.clear();
            let mut total_tokens = 0usize;
            for raw in &tok_buf {
                let norm = config.normalize.normalize(raw);
                if norm.is_empty() {
                    continue;
                }
                total_tokens += 1;
                *counts.entry(norm).or_insert(0) += 1;
            }
            if total_tokens == 0 || counts.is_empty() {
                continue;
            }

            indexed_elements += 1;
            indexed_tokens += counts.len() as u64;

            for (token, count) in &counts {
                let prov = match token_ids.get(token) {
                    Some(&p) => p,
                    None => {
                        let p = tokens.len() as u32;
                        token_ids.insert(token.clone(), p);
                        tokens.push(token.clone());
                        dfs.push(0);
                        p
                    }
                };
                dfs[prov as usize] += 1;
                let score = compute_token_score(*count, total_tokens);
                raw_records.push(encode_bpt_record(prov, score, entity_id));
            }
        }

        if indexed_elements > 0 {
            trie.adjust_stats(indexed_elements as i64, indexed_tokens as i64)?;
        }

        // Assign final trie ids in sorted token order (deterministic across builds).
        let mut order: Vec<u32> = (0..tokens.len() as u32).collect();
        order.sort_unstable_by(|&a, &b| tokens[a as usize].cmp(&tokens[b as usize]));
        let mut final_ids = vec![0u32; tokens.len()];
        let mut final_to_prov: HashMap<u32, u32> = HashMap::new();
        for prov in order {
            let p = prov as usize;
            let trie_id = trie.insert_string_with_df(&tokens[p], dfs[p])?;
            final_ids[p] = trie_id;
            final_to_prov.insert(trie_id, prov);
        }
        for rec in &mut raw_records {
            let prov = u32::from_be_bytes(rec.0[0..4].try_into().unwrap());
            rec.0[0..4].copy_from_slice(&final_ids[prov as usize].to_be_bytes());
        }

        raw_records.sort_unstable();
        let mut duplicate_terms: HashMap<u32, u32> = HashMap::new();
        raw_records.dedup_by(|a, b| {
            let dup = a == b;
            if dup {
                *duplicate_terms
                    .entry(u32::from_be_bytes(a.0[0..4].try_into().unwrap()))
                    .or_default() += 1;
            }
            dup
        });
        for (trie_id, dup_count) in duplicate_terms {
            let prov = final_to_prov[&trie_id];
            for _ in 0..dup_count {
                trie.decrement_doc_count(&tokens[prov as usize])?;
            }
        }

        let (bpt, _) =
            BPlusTree::<14>::bulk_load_into_buffer_manager(buffer_manager, graph_id, raw_records)?;

        Ok((
            Self {
                trie,
                bpt,
                config,
                target,
            },
            TextIndexBuildSummary {
                indexed_elements,
                indexed_tokens,
            },
        ))
    }

    /// Opens an existing `TextIndex` from its catalog descriptor [`SecondaryIndexMeta`].
    pub fn open_from_meta(
        buffer_manager: Arc<BufferManager>,
        graph_id: u32,
        meta: &SecondaryIndexMeta,
    ) -> Result<Self> {
        if meta.kind != IndexKind::TextTrie {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Expected TextTrie index, got {}", meta.kind),
            ));
        }
        let config = TextIndexConfig::decode(&meta.config)?;
        let trie = PagedTrie::open(buffer_manager.clone(), graph_id, meta.root_page)?;
        let bpt = BPlusTree::<14>::open(buffer_manager, PageId::new(graph_id, meta.aux_page));
        Ok(Self {
            trie,
            bpt,
            config,
            target: meta.target,
        })
    }

    pub fn root_page(&self) -> u32 {
        self.trie.header_page_num()
    }

    pub fn bpt_root_page(&self) -> u32 {
        self.bpt.root_page_id.page_number
    }

    /// Tokenizes and normalizes `text`, returning `(total_non_empty_tokens, token_counts)`.
    fn process_text(&self, text: &str) -> (usize, HashMap<String, usize>) {
        let raw_tokens = self.config.tokenize.tokenize(text);
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut total = 0usize;
        for raw in raw_tokens {
            let norm = self.config.normalize.normalize(&raw);
            if norm.is_empty() {
                continue;
            }
            total += 1;
            *counts.entry(norm).or_insert(0) += 1;
        }
        (total, counts)
    }

    /// Indexes a single property `value` belonging to `entity_id`. Non-string values are skipped.
    /// Returns the number of unique normalized tokens inserted.
    pub fn index_value(&self, entity_id: u64, value: &Value) -> Result<usize> {
        let Value::String(text) = value else {
            return Ok(0);
        };
        self.index_str(entity_id, text)
    }

    /// Indexes a string property value for `entity_id`.
    pub fn index_str(&self, entity_id: u64, text: &str) -> Result<usize> {
        let (total_tokens, counts) = self.process_text(text);
        if total_tokens == 0 {
            return Ok(0);
        }

        let unique_tokens = counts.len();
        for (token, count) in counts {
            let trie_id = self.trie.insert_string(&token)?;
            let score = compute_token_score(count, total_tokens);
            let rec = encode_bpt_record(trie_id, score, entity_id);
            if !self.bpt.insert(&rec)? {
                // The entity already has this exact entry (another value of a repeated key):
                // the doc count counts entries, so undo the increment (T2).
                self.trie.decrement_doc_count(&token)?;
            }
        }

        self.trie.adjust_stats(1, unique_tokens as i64)?;
        Ok(unique_tokens)
    }

    /// Number of indexed entities whose value contains `token` (a normalized token), or 0.
    pub fn doc_frequency(&self, token: &str) -> Result<u32> {
        Ok(self.trie.find_exact(token)?.map_or(0, |(_, df)| df))
    }

    /// Removes a previously indexed property `value` belonging to `entity_id`.
    pub fn remove_value(&self, entity_id: u64, value: &Value) -> Result<usize> {
        let Value::String(text) = value else {
            return Ok(0);
        };
        self.remove_str(entity_id, text)
    }

    /// Removes a previously indexed string property value for `entity_id`.
    pub fn remove_str(&self, entity_id: u64, text: &str) -> Result<usize> {
        let (total_tokens, counts) = self.process_text(text);
        if total_tokens == 0 {
            return Ok(0);
        }

        let mut removed = 0usize;
        for (token, count) in counts {
            // Only an entry that was really there counts toward the doc count (T2).
            let score = compute_token_score(count, total_tokens);
            if self.trie.remove_posting_with(&token, |trie_id| {
                self.bpt
                    .delete(&encode_bpt_record(trie_id, score, entity_id))
            })? {
                removed += 1;
            }
        }

        if removed > 0 {
            self.trie.adjust_stats(-1, -(removed as i64))?;
        }
        Ok(removed)
    }

    /// Searches the text index for `query` using `search_type` (`Match` or `Prefix`), up to
    /// `max_errors` Levenshtein character edits per token, and default [`TokenMatch::All`]
    /// semantics for multi-token queries.
    pub fn search(
        &self,
        query: &str,
        search_type: SearchType,
        max_errors: u8,
    ) -> Result<Vec<TextSearchHit>> {
        self.search_with_token_match(query, search_type, max_errors, TokenMatch::All)
    }

    /// Searches the text index for `query` using `search_type` (`Match` or `Prefix`), up to
    /// `max_errors` Levenshtein character edits per token, and the given [`TokenMatch`] mode:
    ///
    /// - Single-token queries are ordered by `(errors ASC, matched_chars ASC, score ASC, entity_id ASC)`.
    /// - Multi-token queries deduplicate distinct normalized tokens (preserving first-occurrence
    ///   order) and either intersect (`TokenMatch::All`) or union (`TokenMatch::Any`) per-token
    ///   matches, ranked by:
    ///   1. More matched query tokens first
    ///   2. Higher priority for earlier tokens (first token weighted highest)
    ///   3. Lower total edit distance
    ///   4. Better (lower, closer to 0) B+Tree relevance score
    pub fn search_with_token_match(
        &self,
        query: &str,
        search_type: SearchType,
        max_errors: u8,
        token_match: TokenMatch,
    ) -> Result<Vec<TextSearchHit>> {
        let mut seen = HashSet::new();
        let query_tokens: Vec<String> = self
            .config
            .tokenize
            .tokenize(query)
            .into_iter()
            .map(|t| self.config.normalize.normalize(&t))
            .filter(|t| !t.is_empty() && seen.insert(t.clone()))
            .collect();

        if query_tokens.is_empty() {
            return Ok(Vec::new());
        }

        if query_tokens.len() == 1 {
            return self.search_single_token(&query_tokens[0], search_type, max_errors);
        }

        self.search_multi_token(&query_tokens, search_type, max_errors, token_match)
    }

    fn search_single_token(
        &self,
        token: &str,
        search_type: SearchType,
        max_errors: u8,
    ) -> Result<Vec<TextSearchHit>> {
        let trie_matches = self.trie.search(token, search_type, max_errors)?;
        if trie_matches.is_empty() {
            return Ok(Vec::new());
        }

        // Fast path: single matched trie_id (always true for exact 0-error match)
        // B+Tree range scan is already sorted by (score ASC, entity_id ASC) with unique entities!
        if trie_matches.len() == 1 {
            let m = trie_matches[0];
            let min = encode_bpt_record(m.trie_id, 0, 0);
            let max = encode_bpt_record(m.trie_id, u32::MAX, MAX_ENTITY_ID);
            let mut hits = Vec::new();
            for rec_res in self.bpt.get_range(&min, &max)? {
                let rec = rec_res?;
                let (_, score, entity_id) = decode_bpt_record(&rec);
                hits.push(TextSearchHit {
                    entity_id,
                    score,
                    errors: m.errors as u32,
                    matched_tokens: 1,
                });
            }
            return Ok(hits);
        }

        // Multiple trie matches (prefix or fuzzy): deduplicate by entity_id keeping best rank
        // Rank key: (errors, matched_chars, score)
        let mut best_by_entity: HashMap<u64, (u8, u16, u32)> = HashMap::new();
        for m in trie_matches {
            let min = encode_bpt_record(m.trie_id, 0, 0);
            let max = encode_bpt_record(m.trie_id, u32::MAX, MAX_ENTITY_ID);
            for rec_res in self.bpt.get_range(&min, &max)? {
                let rec = rec_res?;
                let (_, score, entity_id) = decode_bpt_record(&rec);
                let candidate = (m.errors, m.matched_chars, score);
                best_by_entity
                    .entry(entity_id)
                    .and_modify(|prev| {
                        if candidate < *prev {
                            *prev = candidate;
                        }
                    })
                    .or_insert(candidate);
            }
        }

        let mut ranked: Vec<(u64, u8, u16, u32)> = best_by_entity
            .into_iter()
            .map(|(eid, (err, len, score))| (eid, err, len, score))
            .collect();
        ranked.sort_by_key(|&(eid, err, len, score)| (err, len, score, eid));

        Ok(ranked
            .into_iter()
            .map(|(entity_id, err, _, score)| TextSearchHit {
                entity_id,
                score,
                errors: err as u32,
                matched_tokens: 1,
            })
            .collect())
    }

    fn search_multi_token(
        &self,
        query_tokens: &[String],
        search_type: SearchType,
        max_errors: u8,
        token_match: TokenMatch,
    ) -> Result<Vec<TextSearchHit>> {
        let k = query_tokens.len();

        #[derive(Default)]
        struct EntityAccum {
            /// Per-query-token best `(errors, matched_chars, score)` if matched.
            per_token: Vec<Option<(u8, u16, u32)>>,
        }

        let mut accums: HashMap<u64, EntityAccum> = HashMap::new();

        match token_match {
            TokenMatch::All => {
                // Resolve trie matches for every query token first; fail fast if any token has none.
                let mut token_matches = Vec::with_capacity(k);
                for (tok_idx, tok) in query_tokens.iter().enumerate() {
                    let trie_matches = self.trie.search(tok, search_type, max_errors)?;
                    if trie_matches.is_empty() {
                        return Ok(Vec::new());
                    }
                    let est_postings: u64 = trie_matches.iter().map(|m| m.doc_count as u64).sum();
                    token_matches.push((est_postings, tok_idx, trie_matches));
                }

                // Intersect starting from the rarest token so subsequent scans only probe
                // existing candidates without inserting non-matching entities.
                token_matches.sort_unstable_by_key(|&(est, tok_idx, _)| (est, tok_idx));

                let mut iter = token_matches.into_iter();
                if let Some((_, first_idx, first_matches)) = iter.next() {
                    for m in first_matches {
                        let min = encode_bpt_record(m.trie_id, 0, 0);
                        let max = encode_bpt_record(m.trie_id, u32::MAX, MAX_ENTITY_ID);
                        for rec_res in self.bpt.get_range(&min, &max)? {
                            let rec = rec_res?;
                            let (_, score, entity_id) = decode_bpt_record(&rec);
                            let candidate = (m.errors, m.matched_chars, score);
                            let entry = accums.entry(entity_id).or_insert_with(|| EntityAccum {
                                per_token: vec![None; k],
                            });
                            match entry.per_token[first_idx] {
                                Some(prev) if prev <= candidate => {}
                                _ => entry.per_token[first_idx] = Some(candidate),
                            }
                        }
                    }
                }
                if accums.is_empty() {
                    return Ok(Vec::new());
                }

                for (_, tok_idx, trie_matches) in iter {
                    for m in trie_matches {
                        let min = encode_bpt_record(m.trie_id, 0, 0);
                        let max = encode_bpt_record(m.trie_id, u32::MAX, MAX_ENTITY_ID);
                        for rec_res in self.bpt.get_range(&min, &max)? {
                            let rec = rec_res?;
                            let (_, score, entity_id) = decode_bpt_record(&rec);
                            let Some(entry) = accums.get_mut(&entity_id) else {
                                continue;
                            };
                            let candidate = (m.errors, m.matched_chars, score);
                            match entry.per_token[tok_idx] {
                                Some(prev) if prev <= candidate => {}
                                _ => entry.per_token[tok_idx] = Some(candidate),
                            }
                        }
                    }
                    accums.retain(|_, acc| acc.per_token[tok_idx].is_some());
                    if accums.is_empty() {
                        return Ok(Vec::new());
                    }
                }
            }
            TokenMatch::Any => {
                for (tok_idx, tok) in query_tokens.iter().enumerate() {
                    let trie_matches = self.trie.search(tok, search_type, max_errors)?;
                    for m in trie_matches {
                        let min = encode_bpt_record(m.trie_id, 0, 0);
                        let max = encode_bpt_record(m.trie_id, u32::MAX, MAX_ENTITY_ID);
                        for rec_res in self.bpt.get_range(&min, &max)? {
                            let rec = rec_res?;
                            let (_, score, entity_id) = decode_bpt_record(&rec);
                            let candidate = (m.errors, m.matched_chars, score);
                            let entry = accums.entry(entity_id).or_insert_with(|| EntityAccum {
                                per_token: vec![None; k],
                            });
                            match entry.per_token[tok_idx] {
                                Some(prev) if prev <= candidate => {}
                                _ => entry.per_token[tok_idx] = Some(candidate),
                            }
                        }
                    }
                }
            }
        }

        struct RankedEntity {
            entity_id: u64,
            matched_tokens: u32,
            missing_weight: u64,
            total_errors: u32,
            avg_score: u32,
            avg_matched_chars: u32,
        }

        let mut ranked = Vec::with_capacity(accums.len());
        for (entity_id, acc) in accums {
            let mut matched_tokens = 0u32;
            let mut missing_weight = 0u64;
            let mut total_errors = 0u32;
            let mut score_sum = 0u64;
            let mut chars_sum = 0u64;

            for (i, slot) in acc.per_token.iter().enumerate() {
                if let Some((err, chars, score)) = *slot {
                    matched_tokens += 1;
                    total_errors += err as u32;
                    score_sum += score as u64;
                    chars_sum += chars as u64;
                } else {
                    // Earlier tokens carry higher weight (first token has highest priority)
                    missing_weight += (k - i) as u64;
                }
            }

            if matched_tokens == 0 {
                continue;
            }
            let avg_score = (score_sum / matched_tokens as u64) as u32;
            let avg_matched_chars = (chars_sum / matched_tokens as u64) as u32;

            ranked.push(RankedEntity {
                entity_id,
                matched_tokens,
                missing_weight,
                total_errors,
                avg_score,
                avg_matched_chars,
            });
        }

        ranked.sort_by_key(|r| {
            (
                Reverse(r.matched_tokens),
                r.missing_weight,
                r.total_errors,
                r.avg_score,
                r.avg_matched_chars,
                r.entity_id,
            )
        });

        Ok(ranked
            .into_iter()
            .map(|r| TextSearchHit {
                entity_id: r.entity_id,
                score: r.avg_score,
                errors: r.total_errors,
                matched_tokens: r.matched_tokens,
            })
            .collect())
    }

    /// Every page the index owns (trie and postings tree), as [`Self::free_all_pages`] frees.
    pub fn owned_pages(&self) -> Result<Vec<u32>> {
        let mut pages = self.trie.collect_all_pages()?;
        pages.extend(self.bpt.collect_all_pages()?);
        Ok(pages)
    }

    /// Checks that every term's document frequency equals its number of postings (T2), and
    /// that no posting belongs to a term the trie does not know.
    pub fn check_doc_frequencies(&self) -> Result<()> {
        check_df(self.trie.list_entries()?, &self.bpt.all_records()?, "text")
    }

    /// Reclaims all pages belonging to both the [`PagedTrie`] and the helper [`BPlusTree<14>`]
    /// back to `page_allocator`.
    pub fn free_all_pages(
        &self,
        page_allocator: &PageAllocator,
        catalog_root: &PageGuard,
    ) -> Result<usize> {
        let mut freed = self.trie.free_all_pages(page_allocator, catalog_root)?;
        let bpt_pages = self.bpt.collect_all_pages()?;
        for pg in bpt_pages {
            page_allocator.free_page(pg, catalog_root)?;
            freed += 1;
        }
        Ok(freed)
    }
}

/// Live [`SecondaryIndex`] hook that keeps a [`TextIndex`] incrementally synchronized with
/// graph mutations inside the same page-level write transaction.
#[derive(Debug)]
pub struct TextIndexHook {
    meta: SecondaryIndexMeta,
    index: Arc<TextIndex>,
}

impl TextIndexHook {
    pub fn new(meta: SecondaryIndexMeta, index: Arc<TextIndex>) -> Self {
        Self { meta, index }
    }

    pub fn index(&self) -> &Arc<TextIndex> {
        &self.index
    }
}

impl SecondaryIndex for TextIndexHook {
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

/// Shared by the text and BM25 checks: postings are keyed by a big-endian `u32` term ID.
pub(crate) fn check_df(
    entries: Vec<(String, u32, u32)>,
    postings: &[crate::storage::bplus_tree::Record<14>],
    what: &str,
) -> Result<()> {
    let mut counts: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    for r in postings {
        *counts
            .entry(u32::from_be_bytes(r[0..4].try_into().unwrap()))
            .or_default() += 1;
    }
    for (term, id, df) in entries {
        let n = counts.remove(&id).unwrap_or(0);
        if n != df {
            return Err(crate::error::DatabaseError::TreeIntegrity(format!(
                "{what} index: term {term:?} has df {df} but {n} postings"
            )));
        }
    }
    if let Some((id, n)) = counts.into_iter().next() {
        return Err(crate::error::DatabaseError::TreeIntegrity(format!(
            "{what} index: {n} postings for term ID {id}, which the trie does not hold"
        )));
    }
    Ok(())
}
