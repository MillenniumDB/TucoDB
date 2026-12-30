use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::{BptIter, Record};

/// Maximum 48-bit entity ID (`NodeId` or `EdgeId`).
pub const MAX_ENTITY_ID: u64 = 0x0000_FFFF_FFFF_FFFF;

/// Payload stored alongside `(term_id, entity_id)` in a sparse posting list.
///
/// Designed so the same retrieval core (`PostingCursor` + `maxscore_top_k`) serves both:
/// - Lexical BM25 (`Bm25 { tf, doc_len }`), and
/// - Future learned sparse vectors like SPLADE / BGE-M3 (`Weight(f32)`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PostingPayload {
    Bm25 { tf: u16, doc_len: u16 },
    Weight(f32),
}

/// Abstract forward-only posting list cursor over a single term/dimension, sorted by `entity_id ASC`.
///
/// Decouples sparse retrieval (MaxScore / WAND / selective-filter intersection) from the underlying
/// storage backend (`BPlusTree` in v1, block-compressed segments in the future).
pub trait PostingCursor {
    /// Stable identifier of the term (or sparse dimension) this cursor iterates.
    /// Per-term score contributions are summed in ascending `term_id` order so every
    /// retrieval path produces bit-identical scores for the same (query, entity).
    fn term_id(&self) -> u32;

    /// Current `entity_id` under the cursor, or `None` if exhausted.
    fn doc_id(&self) -> Option<u64>;

    /// Payload at the current position (only valid when `doc_id().is_some()`).
    fn payload(&self) -> PostingPayload;

    /// Advances to the next posting in `entity_id` order.
    fn next(&mut self) -> Result<()>;

    /// Advances monotonically to the first posting with `doc_id >= target_doc_id`.
    fn seek(&mut self, target_doc_id: u64) -> Result<()>;

    /// Guaranteed upper bound on the score contribution of this term for any document.
    fn upper_bound(&self) -> f64;

    /// Exact score contribution of this term for the current posting.
    fn score_current(&self) -> f64;

    /// Guaranteed upper bound on this term's contribution for any document in the cursor's
    /// current storage block (block-compressed backends). Defaults to the term-level bound.
    fn block_max_bound(&self) -> f64 {
        self.upper_bound()
    }

    /// Last `entity_id` of the cursor's current storage block, when the backend has blocks.
    /// Enables whole-block skipping in retrieval; `None` for record-per-posting backends.
    fn block_end_doc_id(&self) -> Option<u64> {
        None
    }

    /// Advances the cursor at block granularity (without decoding block pages) to the first
    /// block with `block_end_doc_id() >= Some(target_doc_id)`, or exhausts it if none exists.
    ///
    /// Must be a no-op if already exhausted or if the current block already covers
    /// `target_doc_id`, and must never advance past any posting with `doc_id >= target_doc_id`.
    #[inline]
    fn shallow_seek(&mut self, _target_doc_id: u64) -> Result<()> {
        Ok(())
    }

    /// Ensures the current posting's block is decoded before reading `score_current()` or
    /// `payload()`. No-op for eagerly decoded or non-block backends.
    #[inline]
    fn ensure_current_decoded(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Shared entity-ID pre-filter passed into sparse and dense Top-K scans.
#[derive(Debug, Clone)]
pub enum EntityFilter {
    /// Accept all entities.
    All,
    /// Accept entities whose bit is set in `words` (O(1) L1-friendly lookup for broad labels).
    Bitset { words: Arc<Vec<u64>> },
    /// Accept entities present in a strictly sorted list of IDs (enables direct-seek fast path).
    SortedIds(Arc<Vec<u64>>),
}

impl EntityFilter {
    /// Returns `true` if `entity_id` passes this filter.
    #[inline]
    pub fn contains(&self, entity_id: u64) -> bool {
        match self {
            Self::All => true,
            Self::Bitset { words } => {
                let idx = (entity_id as usize) >> 6;
                idx < words.len() && ((words[idx] >> (entity_id & 63)) & 1) != 0
            }
            Self::SortedIds(ids) => ids.binary_search(&entity_id).is_ok(),
        }
    }

    /// Builds the best filter representation from a strictly sorted list of candidate `entity_id`s.
    pub fn from_sorted_ids(ids: Vec<u64>) -> Self {
        let max_id = *ids.last().unwrap_or(&0);
        // Use a compact bitset when node IDs fit in <= 2 MB (<= 16M IDs) and there are enough IDs
        // that scanning is preferable to per-ID seeking; callers check `selective_ids()` first.
        if ids.len() >= 256 && max_id < 16_777_216 {
            let words_len = (max_id as usize / 64) + 1;
            let mut words = vec![0u64; words_len];
            for &id in &ids {
                words[(id as usize) >> 6] |= 1u64 << (id & 63);
            }
            Self::Bitset {
                words: Arc::new(words),
            }
        } else {
            Self::SortedIds(Arc::new(ids))
        }
    }

    /// Returns `Some(ids)` when this filter is a small sorted candidate list suitable for direct seeking.
    #[inline]
    pub fn selective_ids(&self) -> Option<&[u64]> {
        match self {
            Self::SortedIds(ids) if ids.len() < 256 => Some(ids.as_slice()),
            _ => None,
        }
    }
}

/// Encodes `(term_id: 4B BE, entity_id: 6B BE, tf: 2B BE, doc_len: 2B BE)` into a 14-byte B+Tree record.
#[inline]
pub fn encode_bm25_posting(term_id: u32, entity_id: u64, tf: u16, doc_len: u16) -> Record<14> {
    let mut bytes = [0u8; 14];
    bytes[0..4].copy_from_slice(&term_id.to_be_bytes());
    bytes[4] = ((entity_id >> 40) & 0xFF) as u8;
    bytes[5] = ((entity_id >> 32) & 0xFF) as u8;
    bytes[6] = ((entity_id >> 24) & 0xFF) as u8;
    bytes[7] = ((entity_id >> 16) & 0xFF) as u8;
    bytes[8] = ((entity_id >> 8) & 0xFF) as u8;
    bytes[9] = (entity_id & 0xFF) as u8;
    bytes[10..12].copy_from_slice(&tf.to_be_bytes());
    bytes[12..14].copy_from_slice(&doc_len.to_be_bytes());
    Record::new(bytes)
}

/// Decodes `(term_id, entity_id, tf, doc_len)` from a 14-byte BM25 posting record.
#[inline]
pub fn decode_bm25_posting(rec: &Record<14>) -> (u32, u64, u16, u16) {
    let b = rec.as_bytes();
    let term_id = u32::from_be_bytes(b[0..4].try_into().unwrap());
    let entity_id = ((b[4] as u64) << 40)
        | ((b[5] as u64) << 32)
        | ((b[6] as u64) << 24)
        | ((b[7] as u64) << 16)
        | ((b[8] as u64) << 8)
        | (b[9] as u64);
    let tf = u16::from_be_bytes(b[10..12].try_into().unwrap());
    let doc_len = u16::from_be_bytes(b[12..14].try_into().unwrap());
    (term_id, entity_id, tf, doc_len)
}

/// Computes Lucene-style non-negative BM25 IDF: `ln(1 + (N - df + 0.5) / (df + 0.5))`.
#[inline]
pub fn bm25_idf(doc_count: u64, df: u32) -> f64 {
    let n = doc_count as f64;
    let d = df as f64;
    let ratio = (n - d + 0.5) / (d + 0.5);
    (1.0 + ratio.max(0.0)).ln()
}

/// Precomputed BM25 TF-normalization constants for one `(avgdl, k1, b)` snapshot.
///
/// The denominator `tf + k1*(1 - b + b*dl/avgdl)` is reassociated as
/// `tf + (k1*(1-b) + (k1*b/avgdl)*dl)` so the hot scoring path does one multiply-add per
/// posting instead of a division and several multiplications. Every scoring path (MaxScore
/// cursors, `score_entities`, `score_entity_prepared`, upper bounds) uses this same form, so
/// scores stay bit-identical across paths. The reassociation can shift results in the last
/// ulp relative to the naive formula; that is intentional and covered by the oracle fixtures.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bm25Scoring {
    k1_plus_1: f64,
    /// `k1 * (1 - b)`
    k1b1: f64,
    /// `k1 * b / max(avgdl, 1e-9)`
    k1b_avgdl: f64,
}

impl Bm25Scoring {
    pub fn new(avgdl: f64, k1: f64, b: f64) -> Self {
        Self {
            k1_plus_1: k1 + 1.0,
            k1b1: k1 * (1.0 - b),
            k1b_avgdl: k1 * b / avgdl.max(1e-9),
        }
    }

    /// BM25 term-frequency & document-length normalized weight for a single posting.
    #[inline]
    pub fn tf_norm(&self, tf: u16, doc_len: u16) -> f64 {
        let tf_f = tf as f64;
        let denom = tf_f + (self.k1b1 + self.k1b_avgdl * doc_len as f64);
        if denom <= 0.0 {
            0.0
        } else {
            (tf_f * self.k1_plus_1) / denom
        }
    }
}

/// Computes the BM25 term-frequency & document-length normalized weight for a single posting.
/// Convenience wrapper over [`Bm25Scoring`]; hot paths should reuse one `Bm25Scoring` instead.
#[inline]
pub fn bm25_tf_norm(tf: u16, doc_len: u16, avgdl: f64, k1: f64, b: f64) -> f64 {
    Bm25Scoring::new(avgdl, k1, b).tf_norm(tf, doc_len)
}

/// B+Tree-backed [`PostingCursor`] for a single BM25 term.
pub struct BptBm25Cursor {
    term_id: u32,
    iter: BptIter<14>,
    current: Option<(u64, u16, u16)>,
    idf_weight: f64,
    scoring: Bm25Scoring,
    upper_bound: f64,
}

impl BptBm25Cursor {
    pub fn new(
        term_id: u32,
        mut iter: BptIter<14>,
        idf_weight: f64,
        scoring: Bm25Scoring,
        upper_bound: f64,
    ) -> Result<Self> {
        let current = match iter.next() {
            Some(Ok(rec)) => {
                let (_, eid, tf, dl) = decode_bm25_posting(&rec);
                Some((eid, tf, dl))
            }
            Some(Err(e)) => return Err(e),
            None => None,
        };
        Ok(Self {
            term_id,
            iter,
            current,
            idf_weight,
            scoring,
            upper_bound,
        })
    }
}

impl PostingCursor for BptBm25Cursor {
    #[inline]
    fn term_id(&self) -> u32 {
        self.term_id
    }

    #[inline]
    fn doc_id(&self) -> Option<u64> {
        self.current.map(|(eid, _, _)| eid)
    }

    #[inline]
    fn payload(&self) -> PostingPayload {
        match self.current {
            Some((_, tf, doc_len)) => PostingPayload::Bm25 { tf, doc_len },
            None => PostingPayload::Bm25 { tf: 0, doc_len: 0 },
        }
    }

    #[inline]
    fn next(&mut self) -> Result<()> {
        if self.current.is_none() {
            return Ok(());
        }
        self.current = match self.iter.next() {
            Some(Ok(rec)) => {
                let (_, eid, tf, dl) = decode_bm25_posting(&rec);
                Some((eid, tf, dl))
            }
            Some(Err(e)) => return Err(e),
            None => None,
        };
        Ok(())
    }

    #[inline]
    fn seek(&mut self, target_doc_id: u64) -> Result<()> {
        match self.current {
            None => return Ok(()),
            Some((cur_eid, _, _)) if cur_eid >= target_doc_id => return Ok(()),
            _ => {}
        }
        let target = encode_bm25_posting(self.term_id, target_doc_id, 0, 0);
        self.iter.seek(&target)?;
        self.current = match self.iter.next() {
            Some(Ok(rec)) => {
                let (_, eid, tf, dl) = decode_bm25_posting(&rec);
                Some((eid, tf, dl))
            }
            Some(Err(e)) => return Err(e),
            None => None,
        };
        Ok(())
    }

    #[inline]
    fn upper_bound(&self) -> f64 {
        self.upper_bound
    }

    #[inline]
    fn score_current(&self) -> f64 {
        match self.current {
            Some((_, tf, dl)) => self.idf_weight * self.scoring.tf_norm(tf, dl),
            None => 0.0,
        }
    }
}

/// Bounded Top-K heap entry (keeps worst item at top of max-heap so it gets evicted first).
/// Final ranking is `(score DESC, entity_id ASC)`.
#[derive(Debug, Clone, Copy)]
struct TopKEntry {
    score: f64,
    entity_id: u64,
}

impl PartialEq for TopKEntry {
    fn eq(&self, other: &Self) -> bool {
        self.score.to_bits() == other.score.to_bits() && self.entity_id == other.entity_id
    }
}

impl Eq for TopKEntry {}

impl PartialOrd for TopKEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TopKEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse score so smallest score is "greatest" (sits at BinaryHeap::peek for eviction);
        // on ties, larger entity_id is "greatest" so it gets evicted first.
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.entity_id.cmp(&other.entity_id))
    }
}

#[inline]
fn push_top_k(heap: &mut BinaryHeap<TopKEntry>, top_k: usize, score: f64, entity_id: u64) {
    if score <= 0.0 {
        return;
    }
    let item = TopKEntry { score, entity_id };
    if heap.len() < top_k {
        heap.push(item);
    } else if let Some(&worst) = heap.peek()
        && item < worst
    {
        heap.pop();
        heap.push(item);
    }
}

fn finish_heap(heap: BinaryHeap<TopKEntry>) -> Vec<(f64, u64)> {
    let mut items = heap.into_vec();
    items.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.entity_id.cmp(&b.entity_id))
    });
    items
        .into_iter()
        .map(|it| (it.score, it.entity_id))
        .collect()
}

/// Exact MaxScore Top-K retrieval over any set of [`PostingCursor`]s.
///
/// Returns up to `top_k` `(score, entity_id)` pairs ordered by `(score DESC, entity_id ASC)`.
/// Automatically takes a direct-seek fast path when `filter` is a small sorted candidate list.
pub fn maxscore_top_k<C: PostingCursor>(
    cursors: Vec<C>,
    top_k: usize,
    filter: &EntityFilter,
) -> Result<Vec<(f64, u64)>> {
    maxscore_top_k_with_cancel(cursors, top_k, filter, None)
}

#[inline]
fn check_cancel(cancel: Option<&AtomicBool>) -> Result<()> {
    if cancel.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
        Err(DatabaseError::Interrupted)
    } else {
        Ok(())
    }
}

/// Relative ULP slack applied to traversal-order upper-bound pruning and pre-canonical
/// admission checks. Because IEEE-754 addition is non-associative (and `tf_norm` can differ
/// by 1 ULP under extreme `k1`/`b`), a UB-ordered partial sum or block/prefix upper bound
/// over `m` terms can round a few ULPs below the canonical ascending `term_id` sum; this
/// slack prevents false pruning at exact `>=` boundaries and score ties.
#[inline]
fn ulp_slack(m: usize) -> f64 {
    1.0 + (m.max(1) as f64) * 4.0 * f64::EPSILON
}

/// Cached Block-Max MaxScore (BMW) window over `[min_doc, end]`.
///
/// Tracks per-block upper bounds for non-essential cursors (`bmax` and prefix sums
/// `rem_bmax`) across the full overlapping block span `[min_doc, end]`, so recomputation
/// runs at most once per block boundary (or when `theta` / `first_essential` advances).
/// Only allocated/used when at least one cursor exposes storage blocks
/// (`block_end_doc_id().is_some()`), keeping record-per-posting backends on a zero-overhead path.
struct BmwWindow {
    end: u64,
    valid: bool,
    slack: f64,
    bmax: Vec<f64>,
    rem_bmax: Vec<f64>,
}

enum WindowAction {
    /// No document in `[min_doc, skip_end]` can reach `theta`; skip essential cursors past
    /// `skip_end` (or terminate if `skip_end == u64::MAX`).
    Skip(u64),
    /// Window cannot be skipped as a whole; `self.bmax` / `self.rem_bmax` are valid for
    /// per-document non-essential pruning up through `self.end`.
    Evaluate,
}

impl BmwWindow {
    fn new(m: usize, enabled: bool, slack: f64) -> Self {
        let cap = if enabled { m } else { 0 };
        Self {
            end: 0,
            valid: false,
            slack,
            bmax: vec![0.0; cap],
            rem_bmax: vec![0.0; cap],
        }
    }

    #[inline]
    fn invalidate(&mut self) {
        self.valid = false;
    }

    /// Recomputes the block-max window at `min_doc` using only directory-level metadata
    /// (`doc_id`, `block_max_bound`, `block_end_doc_id`, `shallow_seek`).
    ///
    /// Bounds every cursor active anywhere in the overlapping block span `[min_doc, win_end]`
    /// (cursors whose next posting lies past `win_end` contribute `0.0`). If the combined
    /// block-max bound cannot reach `theta`, skips the whole span without decoding any skipped
    /// block; otherwise caches `bmax` / `rem_bmax` for the entire span `[min_doc, win_end]`.
    fn recompute<C: PostingCursor>(
        &mut self,
        cursors: &mut [C],
        prefix_ub: &[f64],
        first_essential: usize,
        min_doc: u64,
        min_unskipped: u64,
        theta: f64,
    ) -> Result<WindowAction> {
        let m = cursors.len();
        let mut win_end = u64::MAX;
        for c in &cursors[first_essential..m] {
            if let Some(d) = c.doc_id()
                && d.max(min_unskipped) == min_doc
                && let Some(end) = c.block_end_doc_id()
            {
                win_end = win_end.min(end);
            }
        }

        let mut ess_ub = 0.0f64;
        for c in &cursors[first_essential..m] {
            if let Some(d) = c.doc_id()
                && d.max(min_unskipped) <= win_end
            {
                ess_ub += c.block_max_bound();
                if let Some(end) = c.block_end_doc_id() {
                    win_end = win_end.min(end);
                }
            }
        }

        // Fast skip: if essential block-max bounds plus the global upper bounds of all
        // non-essential cursors already cannot reach `theta`, skip `[min_doc, win_end]`
        // immediately without touching non-essential cursors or letting them shrink `win_end`.
        let global_ne_ub = if first_essential > 0 {
            prefix_ub[first_essential - 1]
        } else {
            0.0
        };
        if (ess_ub + global_ne_ub) * self.slack < theta {
            self.valid = false;
            return Ok(WindowAction::Skip(win_end));
        }

        let mut ne_acc = 0.0f64;
        for (i, c) in cursors[..first_essential].iter_mut().enumerate() {
            c.shallow_seek(min_doc)?;
            let b = match c.doc_id() {
                Some(d) if d <= win_end => {
                    if let Some(end) = c.block_end_doc_id() {
                        win_end = win_end.min(end);
                    }
                    c.block_max_bound()
                }
                _ => 0.0,
            };
            self.bmax[i] = b;
            ne_acc += b;
            self.rem_bmax[i] = ne_acc;
        }

        if (ess_ub + ne_acc) * self.slack < theta {
            self.valid = false;
            return Ok(WindowAction::Skip(win_end));
        }

        self.end = win_end;
        self.valid = true;
        Ok(WindowAction::Evaluate)
    }
}

#[inline]
fn meets_floor(score: f64, floor: Option<(f64, bool)>) -> bool {
    match floor {
        None => score > 0.0,
        Some((t, false)) => score > t,
        Some((t, true)) => score >= t,
    }
}

/// Cancellable variant of [`maxscore_top_k`].
///
/// Checks `cancel` at entry and on every candidate document in both the MaxScore loop and
/// the selective-seek fast path, returning `Err(DatabaseError::Interrupted)` promptly.
pub fn maxscore_top_k_with_cancel<C: PostingCursor>(
    cursors: Vec<C>,
    top_k: usize,
    filter: &EntityFilter,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<(f64, u64)>> {
    maxscore_top_k_with_floor_and_cancel(cursors, top_k, None, filter, cancel)
}

/// Exact MaxScore Top-K retrieval with an optional minimum score floor `(threshold, inclusive)`.
///
/// Combining a floor with Top-K starts the pruning threshold at `threshold` and continues
/// raising it as better hits fill the `top_k` heap, avoiding full-corpus materialization
/// for queries such as `WHERE BM25_SCORE(...) > t ORDER BY ... DESC LIMIT k`.
pub fn maxscore_top_k_with_floor_and_cancel<C: PostingCursor>(
    mut cursors: Vec<C>,
    top_k: usize,
    min_threshold: Option<(f64, bool)>,
    filter: &EntityFilter,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<(f64, u64)>> {
    check_cancel(cancel)?;
    if top_k == 0 || cursors.is_empty() {
        return Ok(Vec::new());
    }
    if min_threshold.is_some_and(|(t, _)| t.is_nan()) {
        return Ok(Vec::new());
    }

    // Drop already-exhausted or zero-bound cursors
    cursors.retain(|c| c.doc_id().is_some() && c.upper_bound() > 0.0);
    if cursors.is_empty() {
        return Ok(Vec::new());
    }

    // Sort cursors by upper_bound ASC so prefix_ub[i] = sum(0..=i) grows slowly.
    cursors.sort_by(|a, b| a.upper_bound().total_cmp(&b.upper_bound()));

    let m = cursors.len();
    let slack = ulp_slack(m);
    let mut prefix_ub = Vec::with_capacity(m);
    let mut acc = 0.0f64;
    for c in &cursors {
        acc += c.upper_bound();
        prefix_ub.push(acc);
    }

    let floor = min_threshold.map_or(0.0, |(t, _)| t.max(0.0));
    if floor > 0.0 && prefix_ub[m - 1] * slack < floor {
        return Ok(Vec::new());
    }

    // Fast path for highly selective sorted candidate lists: seek cursors directly to each target ID.
    if let Some(target_ids) = filter.selective_ids() {
        return selective_seek_top_k(
            &mut cursors,
            &prefix_ub,
            top_k,
            min_threshold,
            target_ids,
            cancel,
        );
    }

    // Canonical summation order (ascending term_id), independent of the UB-sorted traversal
    // order and of the dynamic essential/non-essential partition, so recorded scores are
    // bit-identical to the point-probe scoring paths. The hot loop keeps the traversal-order
    // partial sum (with ULP slack) for pruning and heap admission; only candidates that can
    // enter the heap pay the canonical re-sum. A generation stamp marks which contributions
    // belong to the current candidate, so no per-candidate clearing is needed.
    let mut sum_order: Vec<usize> = (0..m).collect();
    sum_order.sort_unstable_by_key(|&i| cursors[i].term_id());
    let mut contrib = vec![0.0f64; m];
    let mut stamp = vec![0u64; m];
    let mut generation = 0u64;

    let mut heap: BinaryHeap<TopKEntry> = BinaryHeap::with_capacity(top_k.min(1024) + 1);
    let mut first_essential: usize = 0;
    if floor > 0.0 {
        while first_essential < m && prefix_ub[first_essential] * slack < floor {
            first_essential += 1;
        }
    }

    let has_blocks = cursors.iter().any(|c| c.block_end_doc_id().is_some());
    let mut win = BmwWindow::new(m, has_blocks, slack);
    let mut min_unskipped = 0u64;
    let mut has_deferred_essential = false;

    while first_essential < m {
        check_cancel(cancel)?;
        // Find minimum doc_id across all essential cursors (clamped to `min_unskipped` for
        // deferred essential cursors whose undecoded block spans past a prior skip).
        let mut min_doc = u64::MAX;
        for c in &cursors[first_essential..m] {
            if let Some(d) = c.doc_id() {
                let eff = d.max(min_unskipped);
                if eff < min_doc {
                    min_doc = eff;
                }
            }
        }
        if min_doc == u64::MAX {
            break;
        }

        let heap_theta = if heap.len() >= top_k {
            heap.peek().map_or(0.0, |w| w.score)
        } else {
            0.0
        };
        let theta = heap_theta.max(floor);
        let can_prune = heap.len() >= top_k || floor > 0.0;

        if has_blocks
            && can_prune
            && (!win.valid || min_doc > win.end)
            && let WindowAction::Skip(skip_end) = win.recompute(
                &mut cursors,
                &prefix_ub,
                first_essential,
                min_doc,
                min_unskipped,
                theta,
            )?
        {
            if skip_end == u64::MAX {
                break;
            }
            let skip_to = skip_end + 1;
            min_unskipped = min_unskipped.max(skip_to);
            for c in &mut cursors[first_essential..m] {
                if c.doc_id().is_some_and(|d| d <= skip_end) {
                    if c.block_end_doc_id().is_none_or(|end| end <= skip_end) {
                        c.seek(skip_to)?;
                    } else {
                        has_deferred_essential = true;
                    }
                }
            }
            continue;
        }

        // Materialize any essential cursors left undecoded across a prior skip before
        // evaluating candidates inside the active window.
        if has_deferred_essential {
            has_deferred_essential = false;
            for c in &mut cursors[first_essential..m] {
                if c.doc_id().is_some_and(|d| d < min_unskipped) {
                    c.seek(min_unskipped)?;
                }
            }
            min_doc = u64::MAX;
            for c in &cursors[first_essential..m] {
                if let Some(d) = c.doc_id()
                    && d < min_doc
                {
                    min_doc = d;
                }
            }
            if min_doc == u64::MAX {
                break;
            }
            if win.valid && min_doc > win.end {
                win.invalidate();
                continue;
            }
        }

        // Skip entities rejected by the pre-filter without touching non-essential lists.
        if !filter.contains(min_doc) {
            for c in &mut cursors[first_essential..m] {
                if c.doc_id() == Some(min_doc) {
                    c.next()?;
                }
            }
            if win.valid && min_doc == win.end {
                win.invalidate();
            }
            continue;
        }

        // Accumulate contributions from essential cursors at `min_doc` and advance them.
        generation += 1;
        let mut partial = 0.0f64;
        for (off, c) in cursors[first_essential..m].iter_mut().enumerate() {
            if c.doc_id() == Some(min_doc) {
                c.ensure_current_decoded()?;
                let s = c.score_current();
                let pos = first_essential + off;
                contrib[pos] = s;
                stamp[pos] = generation;
                partial += s;
                c.next()?;
            }
        }

        // Probe non-essential cursors from highest UB down to 0, pruning whenever impossible to beat theta.
        let mut pruned = false;
        let mut i = first_essential;
        while i > 0 {
            i -= 1;
            let rem = if win.valid {
                win.rem_bmax[i]
            } else {
                prefix_ub[i]
            };
            if can_prune && (partial + rem) * slack < theta {
                pruned = true;
                break;
            }
            if win.valid && win.bmax[i] == 0.0 {
                continue;
            }
            cursors[i].seek(min_doc)?;
            if cursors[i].doc_id() == Some(min_doc) {
                cursors[i].ensure_current_decoded()?;
                let s = cursors[i].score_current();
                contrib[i] = s;
                stamp[i] = generation;
                partial += s;
            }
        }

        // Heap admission is gated on the traversal-order partial sum (with ULP slack);
        // candidates that pass pay the canonical re-sum so recorded scores and exact
        // boundary/tie checks are bit-identical across retrieval paths.
        if !pruned && partial > 0.0 && (!can_prune || partial * slack >= theta) {
            let mut score = 0.0f64;
            for &i in &sum_order {
                if stamp[i] == generation {
                    score += contrib[i];
                }
            }
            if meets_floor(score, min_threshold) && (heap.len() < top_k || score >= heap_theta) {
                let prev_full = heap.len() >= top_k;
                push_top_k(&mut heap, top_k, score, min_doc);

                if heap.len() >= top_k {
                    let new_heap_theta = heap.peek().map_or(0.0, |w| w.score);
                    if !prev_full || new_heap_theta > heap_theta {
                        win.invalidate();
                    }
                    let new_theta = new_heap_theta.max(floor);
                    while first_essential < m && prefix_ub[first_essential] * slack < new_theta {
                        first_essential += 1;
                        win.invalidate();
                    }
                }
            }
        }

        if win.valid && min_doc == win.end {
            win.invalidate();
        }
    }

    Ok(finish_heap(heap))
}

/// Exact MaxScore retrieval of **all** documents whose score beats a fixed floor,
/// ordered `(score DESC, entity_id ASC)`.
///
/// Unlike top-k, the floor never rises, so the essential/non-essential partition is computed
/// once up front. `inclusive` selects `score >= threshold` instead of `score > threshold`.
/// Pruning uses the same guaranteed upper bounds as top-k, so no qualifying document is
/// missed (strict `<` with ULP slack keeps exact-boundary candidates).
pub fn maxscore_above_threshold_with_cancel<C: PostingCursor>(
    mut cursors: Vec<C>,
    threshold: f64,
    inclusive: bool,
    filter: &EntityFilter,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<(f64, u64)>> {
    check_cancel(cancel)?;
    if cursors.is_empty() || threshold.is_nan() {
        return Ok(Vec::new());
    }
    cursors.retain(|c| c.doc_id().is_some() && c.upper_bound() > 0.0);
    if cursors.is_empty() {
        return Ok(Vec::new());
    }
    cursors.sort_by(|a, b| a.upper_bound().total_cmp(&b.upper_bound()));
    let m = cursors.len();
    let slack = ulp_slack(m);
    let mut prefix_ub = Vec::with_capacity(m);
    let mut acc = 0.0f64;
    for c in &cursors {
        acc += c.upper_bound();
        prefix_ub.push(acc);
    }

    if prefix_ub[m - 1] * slack < threshold {
        return Ok(Vec::new());
    }

    if let Some(target_ids) = filter.selective_ids() {
        return selective_seek_above_threshold(
            &mut cursors,
            &prefix_ub,
            threshold,
            inclusive,
            target_ids,
            cancel,
        );
    }

    // Fixed floor: the essential partition is static. If even the grand total upper bound
    // cannot reach it, no document qualifies.
    let mut first_essential = 0usize;
    while first_essential < m && prefix_ub[first_essential] * slack < threshold {
        first_essential += 1;
    }
    if first_essential == m {
        return Ok(Vec::new());
    }

    let mut sum_order: Vec<usize> = (0..m).collect();
    sum_order.sort_unstable_by_key(|&i| cursors[i].term_id());
    let mut contrib = vec![0.0f64; m];
    let mut stamp = vec![0u64; m];
    let mut generation = 0u64;
    let mut hits: Vec<(f64, u64)> = Vec::new();

    let has_blocks = cursors.iter().any(|c| c.block_end_doc_id().is_some());
    let can_prune = threshold > 0.0;
    let mut win = BmwWindow::new(m, has_blocks && can_prune, slack);
    let mut min_unskipped = 0u64;
    let mut has_deferred_essential = false;

    loop {
        check_cancel(cancel)?;
        let mut min_doc = u64::MAX;
        for c in &cursors[first_essential..m] {
            if let Some(d) = c.doc_id() {
                let eff = d.max(min_unskipped);
                if eff < min_doc {
                    min_doc = eff;
                }
            }
        }
        if min_doc == u64::MAX {
            break;
        }

        if has_blocks
            && can_prune
            && (!win.valid || min_doc > win.end)
            && let WindowAction::Skip(skip_end) = win.recompute(
                &mut cursors,
                &prefix_ub,
                first_essential,
                min_doc,
                min_unskipped,
                threshold,
            )?
        {
            if skip_end == u64::MAX {
                break;
            }
            let skip_to = skip_end + 1;
            min_unskipped = min_unskipped.max(skip_to);
            for c in &mut cursors[first_essential..m] {
                if c.doc_id().is_some_and(|d| d <= skip_end) {
                    if c.block_end_doc_id().is_none_or(|end| end <= skip_end) {
                        c.seek(skip_to)?;
                    } else {
                        has_deferred_essential = true;
                    }
                }
            }
            continue;
        }

        if has_deferred_essential {
            has_deferred_essential = false;
            for c in &mut cursors[first_essential..m] {
                if c.doc_id().is_some_and(|d| d < min_unskipped) {
                    c.seek(min_unskipped)?;
                }
            }
            min_doc = u64::MAX;
            for c in &cursors[first_essential..m] {
                if let Some(d) = c.doc_id()
                    && d < min_doc
                {
                    min_doc = d;
                }
            }
            if min_doc == u64::MAX {
                break;
            }
            if win.valid && min_doc > win.end {
                win.invalidate();
                continue;
            }
        }

        if !filter.contains(min_doc) {
            for c in &mut cursors[first_essential..m] {
                if c.doc_id() == Some(min_doc) {
                    c.next()?;
                }
            }
            if win.valid && min_doc == win.end {
                win.invalidate();
            }
            continue;
        }

        generation += 1;
        let mut partial = 0.0f64;
        for (off, c) in cursors[first_essential..m].iter_mut().enumerate() {
            if c.doc_id() == Some(min_doc) {
                c.ensure_current_decoded()?;
                let s = c.score_current();
                let pos = first_essential + off;
                contrib[pos] = s;
                stamp[pos] = generation;
                partial += s;
                c.next()?;
            }
        }

        let mut pruned = false;
        let mut i = first_essential;
        while i > 0 {
            i -= 1;
            let rem = if win.valid {
                win.rem_bmax[i]
            } else {
                prefix_ub[i]
            };
            if (partial + rem) * slack < threshold {
                pruned = true;
                break;
            }
            if win.valid && win.bmax[i] == 0.0 {
                continue;
            }
            cursors[i].seek(min_doc)?;
            if cursors[i].doc_id() == Some(min_doc) {
                cursors[i].ensure_current_decoded()?;
                let s = cursors[i].score_current();
                contrib[i] = s;
                stamp[i] = generation;
                partial += s;
            }
        }

        if !pruned {
            let mut score = 0.0f64;
            for &i in &sum_order {
                if stamp[i] == generation {
                    score += contrib[i];
                }
            }
            if score > threshold || (inclusive && score == threshold) {
                hits.push((score, min_doc));
            }
        }

        if win.valid && min_doc == win.end {
            win.invalidate();
        }
    }

    hits.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    Ok(hits)
}

/// Selective-seek variant of [`maxscore_above_threshold_with_cancel`] for small sorted
/// candidate lists: every candidate is probed against the fixed floor.
fn selective_seek_above_threshold<C: PostingCursor>(
    cursors: &mut [C],
    prefix_ub: &[f64],
    threshold: f64,
    inclusive: bool,
    sorted_ids: &[u64],
    cancel: Option<&AtomicBool>,
) -> Result<Vec<(f64, u64)>> {
    let m = cursors.len();
    let slack = ulp_slack(m);
    if m == 0 || prefix_ub[m - 1] * slack < threshold {
        return Ok(Vec::new());
    }
    let mut sum_order: Vec<usize> = (0..m).collect();
    sum_order.sort_unstable_by_key(|&i| cursors[i].term_id());
    let mut contrib = vec![0.0f64; m];
    let mut stamp = vec![0u64; m];
    let mut generation = 0u64;
    let mut hits: Vec<(f64, u64)> = Vec::new();

    for &doc_id in sorted_ids {
        check_cancel(cancel)?;
        generation += 1;
        let mut partial = 0.0f64;
        let mut pruned = false;
        let mut i = m;
        while i > 0 {
            i -= 1;
            if (partial + prefix_ub[i]) * slack < threshold {
                pruned = true;
                break;
            }
            cursors[i].seek(doc_id)?;
            if cursors[i].doc_id() == Some(doc_id) {
                cursors[i].ensure_current_decoded()?;
                let s = cursors[i].score_current();
                contrib[i] = s;
                stamp[i] = generation;
                partial += s;
            }
        }
        if !pruned {
            let mut score = 0.0f64;
            for &i in &sum_order {
                if stamp[i] == generation {
                    score += contrib[i];
                }
            }
            if score > threshold || (inclusive && score == threshold) {
                hits.push((score, doc_id));
            }
        }
    }

    hits.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    Ok(hits)
}

fn selective_seek_top_k<C: PostingCursor>(
    cursors: &mut [C],
    prefix_ub: &[f64],
    top_k: usize,
    min_threshold: Option<(f64, bool)>,
    sorted_ids: &[u64],
    cancel: Option<&AtomicBool>,
) -> Result<Vec<(f64, u64)>> {
    let mut heap: BinaryHeap<TopKEntry> = BinaryHeap::with_capacity(top_k.min(1024) + 1);
    let m = cursors.len();
    let slack = ulp_slack(m);
    let floor = min_threshold.map_or(0.0, |(t, _)| t.max(0.0));
    if m == 0 || (floor > 0.0 && prefix_ub[m - 1] * slack < floor) {
        return Ok(Vec::new());
    }

    // Canonical summation order, as in the general MaxScore loop: only heap-admitted
    // candidates pay the re-sum; a generation stamp avoids per-candidate clearing.
    let mut sum_order: Vec<usize> = (0..m).collect();
    sum_order.sort_unstable_by_key(|&i| cursors[i].term_id());
    let mut contrib = vec![0.0f64; m];
    let mut stamp = vec![0u64; m];
    let mut generation = 0u64;

    for &doc_id in sorted_ids {
        check_cancel(cancel)?;
        let heap_theta = if heap.len() >= top_k {
            heap.peek().map_or(0.0, |w| w.score)
        } else {
            0.0
        };
        let theta = heap_theta.max(floor);
        let can_prune = heap.len() >= top_k || floor > 0.0;

        generation += 1;
        let mut partial = 0.0f64;
        let mut pruned = false;
        let mut i = m;
        while i > 0 {
            i -= 1;
            if can_prune && (partial + prefix_ub[i]) * slack < theta {
                pruned = true;
                break;
            }
            cursors[i].seek(doc_id)?;
            if cursors[i].doc_id() == Some(doc_id) {
                cursors[i].ensure_current_decoded()?;
                let s = cursors[i].score_current();
                contrib[i] = s;
                stamp[i] = generation;
                partial += s;
            }
        }

        // A pruned candidate cannot beat theta (the heap is full or floor exceeds it).
        if !pruned && partial > 0.0 && (!can_prune || partial * slack >= theta) {
            let mut score = 0.0f64;
            for &i in &sum_order {
                if stamp[i] == generation {
                    score += contrib[i];
                }
            }
            if meets_floor(score, min_threshold) && (heap.len() < top_k || score >= heap_theta) {
                push_top_k(&mut heap, top_k, score, doc_id);
            }
        }
    }

    Ok(finish_heap(heap))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockCursor {
        term_id: u32,
        postings: Vec<(u64, f64)>,
        pos: usize,
        ub: f64,
    }

    impl MockCursor {
        fn new(term_id: u32, postings: Vec<(u64, f64)>, ub: f64) -> Self {
            Self {
                term_id,
                postings,
                pos: 0,
                ub,
            }
        }
    }

    impl PostingCursor for MockCursor {
        fn term_id(&self) -> u32 {
            self.term_id
        }
        fn doc_id(&self) -> Option<u64> {
            self.postings.get(self.pos).map(|&(d, _)| d)
        }
        fn payload(&self) -> PostingPayload {
            PostingPayload::Weight(self.score_current() as f32)
        }
        fn next(&mut self) -> Result<()> {
            if self.pos < self.postings.len() {
                self.pos += 1;
            }
            Ok(())
        }
        fn seek(&mut self, target_doc_id: u64) -> Result<()> {
            while self.pos < self.postings.len() && self.postings[self.pos].0 < target_doc_id {
                self.pos += 1;
            }
            Ok(())
        }
        fn upper_bound(&self) -> f64 {
            self.ub
        }
        fn score_current(&self) -> f64 {
            self.postings.get(self.pos).map_or(0.0, |&(_, s)| s)
        }
    }

    /// Non-associative IEEE-754 summation: ascending `term_id` order `(a + b) + c` exceeds
    /// UB-descending traversal order `(c + b) + a` by 1 ULP. Neither `>=` threshold mode nor
    /// top-k with floor may falsely prune the document at that exact boundary.
    #[test]
    fn ulp_non_associativity_does_not_falsely_prune() {
        let small = 1e-16_f64;
        let big = 1.0_f64;
        let canonical = (small + small) + big;
        let traversal = (big + small) + small;
        assert!(
            canonical > traversal,
            "expected canonical ({canonical:?}) > traversal ({traversal:?})"
        );

        let make = || {
            vec![
                MockCursor::new(0, vec![(1, small)], small),
                MockCursor::new(1, vec![(1, small)], small),
                MockCursor::new(2, vec![(1, big)], big),
            ]
        };

        // Inclusive threshold at exact canonical score must retain doc 1 (general & selective).
        let hits =
            maxscore_above_threshold_with_cancel(make(), canonical, true, &EntityFilter::All, None)
                .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1, 1);
        assert_eq!(hits[0].0.to_bits(), canonical.to_bits());

        let sel = EntityFilter::from_sorted_ids(vec![1]);
        let hits_sel =
            maxscore_above_threshold_with_cancel(make(), canonical, true, &sel, None).unwrap();
        assert_eq!(hits_sel, hits);

        // Top-k with exact inclusive floor must also retain doc 1.
        let top = maxscore_top_k_with_floor_and_cancel(
            make(),
            1,
            Some((canonical, true)),
            &EntityFilter::All,
            None,
        )
        .unwrap();
        assert_eq!(top, hits);
    }

    #[test]
    fn top_k_with_floor_respects_strict_and_inclusive_bounds() {
        let make = || {
            vec![
                MockCursor::new(0, vec![(1, 0.5), (2, 1.0), (3, 1.5), (4, 2.0)], 2.0),
                MockCursor::new(1, vec![(1, 0.5), (2, 0.5), (3, 0.5)], 0.5),
            ]
        };
        // Scores: doc1=1.0, doc2=1.5, doc3=2.0, doc4=2.0.
        let strict = maxscore_top_k_with_floor_and_cancel(
            make(),
            2,
            Some((1.5, false)),
            &EntityFilter::All,
            None,
        )
        .unwrap();
        assert_eq!(strict, vec![(2.0, 3), (2.0, 4)]);

        let inc = maxscore_top_k_with_floor_and_cancel(
            make(),
            3,
            Some((1.5, true)),
            &EntityFilter::All,
            None,
        )
        .unwrap();
        assert_eq!(inc, vec![(2.0, 3), (2.0, 4), (1.5, 2)]);

        let sel = EntityFilter::from_sorted_ids(vec![1, 2, 4]);
        let inc_sel =
            maxscore_top_k_with_floor_and_cancel(make(), 2, Some((1.5, true)), &sel, None).unwrap();
        assert_eq!(inc_sel, vec![(2.0, 4), (1.5, 2)]);
    }

    use std::sync::atomic::AtomicUsize;

    /// Block-structured mock cursor mirroring `BmwBm25Cursor`'s lazy-decoding contract.
    /// Increments `decoded_counter` whenever a block is decoded and panics if `score_current()`
    /// or `payload()` is called without decoding the current block first.
    struct MockBlockCursor {
        term_id: u32,
        blocks: Vec<Vec<(u64, f64)>>,
        block_ubs: Vec<f64>,
        block_ends: Vec<u64>,
        block_idx: usize,
        pos: usize,
        decoded: bool,
        ub: f64,
        decoded_counter: Arc<AtomicUsize>,
    }

    impl MockBlockCursor {
        fn new(
            term_id: u32,
            blocks: Vec<Vec<(u64, f64)>>,
            decoded_counter: Arc<AtomicUsize>,
        ) -> Self {
            let blocks: Vec<Vec<(u64, f64)>> =
                blocks.into_iter().filter(|b| !b.is_empty()).collect();
            let block_ubs: Vec<f64> = blocks
                .iter()
                .map(|b| b.iter().map(|&(_, s)| s).fold(0.0f64, f64::max))
                .collect();
            let block_ends: Vec<u64> = blocks.iter().map(|b| b.last().unwrap().0).collect();
            let ub = block_ubs.iter().copied().fold(0.0f64, f64::max);
            Self {
                term_id,
                blocks,
                block_ubs,
                block_ends,
                block_idx: 0,
                pos: 0,
                decoded: false,
                ub,
                decoded_counter,
            }
        }

        fn with_custom_ends(mut self, ends: Vec<u64>) -> Self {
            self.block_ends = ends;
            self
        }

        fn decode_current(&mut self) {
            if !self.decoded && self.block_idx < self.blocks.len() {
                self.decoded = true;
                self.decoded_counter.fetch_add(1, AtomicOrdering::Relaxed);
            }
        }
    }

    impl PostingCursor for MockBlockCursor {
        fn term_id(&self) -> u32 {
            self.term_id
        }

        fn doc_id(&self) -> Option<u64> {
            let blk = self.blocks.get(self.block_idx)?;
            if self.decoded {
                blk.get(self.pos).map(|&(d, _)| d)
            } else {
                Some(blk[0].0)
            }
        }

        fn payload(&self) -> PostingPayload {
            assert!(
                self.decoded,
                "payload() called on undecoded MockBlockCursor"
            );
            PostingPayload::Weight(self.score_current() as f32)
        }

        fn next(&mut self) -> Result<()> {
            let Some(blk) = self.blocks.get(self.block_idx) else {
                return Ok(());
            };
            if !self.decoded {
                if blk.len() <= 1 {
                    self.block_idx += 1;
                    self.pos = 0;
                    return Ok(());
                }
                self.decode_current();
            }
            self.pos += 1;
            if self.pos >= self.blocks[self.block_idx].len() {
                self.block_idx += 1;
                self.pos = 0;
                self.decoded = false;
            }
            Ok(())
        }

        fn seek(&mut self, target_doc_id: u64) -> Result<()> {
            if let Some(cur) = self.doc_id() {
                if cur >= target_doc_id {
                    return Ok(());
                }
            } else {
                return Ok(());
            }
            if target_doc_id <= self.block_ends[self.block_idx] {
                self.decode_current();
                let blk = &self.blocks[self.block_idx];
                let rel = blk[self.pos..].partition_point(|&(d, _)| d < target_doc_id);
                self.pos += rel;
                if self.pos >= blk.len() {
                    self.block_idx += 1;
                    self.pos = 0;
                    self.decoded = false;
                }
                return Ok(());
            }
            self.block_idx += 1;
            while self.block_idx < self.blocks.len()
                && self.block_ends[self.block_idx] < target_doc_id
            {
                self.block_idx += 1;
            }
            self.pos = 0;
            self.decoded = false;
            if self.block_idx < self.blocks.len()
                && target_doc_id > self.blocks[self.block_idx][0].0
            {
                self.decode_current();
                let blk = &self.blocks[self.block_idx];
                self.pos = blk.partition_point(|&(d, _)| d < target_doc_id);
                if self.pos >= blk.len() {
                    self.block_idx += 1;
                    self.pos = 0;
                    self.decoded = false;
                }
            }
            Ok(())
        }

        fn upper_bound(&self) -> f64 {
            self.ub
        }

        fn score_current(&self) -> f64 {
            assert!(
                self.decoded,
                "score_current() called on undecoded MockBlockCursor"
            );
            self.blocks
                .get(self.block_idx)
                .and_then(|b| b.get(self.pos))
                .map_or(0.0, |&(_, s)| s)
        }

        fn block_max_bound(&self) -> f64 {
            self.block_ubs.get(self.block_idx).copied().unwrap_or(0.0)
        }

        fn block_end_doc_id(&self) -> Option<u64> {
            self.block_ends.get(self.block_idx).copied()
        }

        fn shallow_seek(&mut self, target_doc_id: u64) -> Result<()> {
            if self.block_idx >= self.blocks.len()
                || target_doc_id <= self.block_ends[self.block_idx]
            {
                return Ok(());
            }
            self.block_idx += 1;
            while self.block_idx < self.blocks.len()
                && self.block_ends[self.block_idx] < target_doc_id
            {
                self.block_idx += 1;
            }
            self.pos = 0;
            self.decoded = false;
            Ok(())
        }

        fn ensure_current_decoded(&mut self) -> Result<()> {
            self.decode_current();
            Ok(())
        }
    }

    fn brute_force_rank(
        terms: &[(u32, Vec<(u64, f64)>)],
        filter: &EntityFilter,
    ) -> Vec<(f64, u64)> {
        use std::collections::BTreeMap;
        let mut sorted: Vec<&(u32, Vec<(u64, f64)>)> = terms.iter().collect();
        sorted.sort_by_key(|(tid, _)| *tid);
        let mut scores: BTreeMap<u64, f64> = BTreeMap::new();
        for (_, postings) in sorted {
            for &(doc, s) in postings {
                if filter.contains(doc) {
                    *scores.entry(doc).or_insert(0.0) += s;
                }
            }
        }
        let mut out: Vec<(f64, u64)> = scores
            .into_iter()
            .filter(|&(_, s)| s > 0.0)
            .map(|(d, s)| (s, d))
            .collect();
        out.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        out
    }

    #[test]
    fn bmw_skips_low_scoring_blocks_without_decoding() {
        // 1. Single-term top-k: block 0 has high scores, blocks 1..=20 have low scores,
        //    block 21 has one winning doc. All 20 middle blocks must be skipped undecoded.
        let mut blocks = Vec::new();
        blocks.push((0..16u64).map(|d| (d, 5.0)).collect());
        for b in 1..=20u64 {
            let start = b * 16;
            blocks.push((start..start + 16).map(|d| (d, 0.5)).collect());
        }
        blocks.push(vec![(400, 9.0)]);
        let decoded = Arc::new(AtomicUsize::new(0));
        let cur = MockBlockCursor::new(0, blocks.clone(), decoded.clone());
        let top = maxscore_top_k(vec![cur], 5, &EntityFilter::All).unwrap();
        assert_eq!(top.len(), 5);
        assert_eq!(top[0], (9.0, 400));
        assert_eq!(
            decoded.load(AtomicOrdering::Relaxed),
            2,
            "only block 0 and block 21 should be decoded"
        );

        // 2. Multi-term top-k with staggered block boundaries: 3 terms × 22 blocks = 66 blocks.
        let decoded = Arc::new(AtomicUsize::new(0));
        let mut cursors = Vec::new();
        let mut raw_terms = Vec::new();
        for t in 0..3u32 {
            let mut t_blocks = Vec::new();
            let mut flat = Vec::new();
            let offset = t as u64 * 3;
            let b0: Vec<(u64, f64)> = (0..16u64)
                .map(|i| (i + offset, 3.0 + t as f64 * 0.2))
                .collect();
            flat.extend_from_slice(&b0);
            t_blocks.push(b0);
            for b in 1..=20u64 {
                let start = b * 32 + offset;
                let blk: Vec<(u64, f64)> = (start..start + 16).map(|d| (d, 0.25)).collect();
                flat.extend_from_slice(&blk);
                t_blocks.push(blk);
            }
            let last = vec![(1000, 6.0)];
            flat.extend_from_slice(&last);
            t_blocks.push(last);
            raw_terms.push((t, flat));
            cursors.push(MockBlockCursor::new(t, t_blocks, decoded.clone()));
        }
        let expected: Vec<(f64, u64)> = brute_force_rank(&raw_terms, &EntityFilter::All)
            .into_iter()
            .take(5)
            .collect();
        let got = maxscore_top_k(cursors, 5, &EntityFilter::All).unwrap();
        assert_eq!(got, expected);
        let dec = decoded.load(AtomicOrdering::Relaxed);
        assert!(
            dec <= 9,
            "expected <= 9 decoded blocks out of 66, got {dec}"
        );

        // 3. Fixed-threshold scan skips all low blocks without decoding.
        let decoded = Arc::new(AtomicUsize::new(0));
        let cur = MockBlockCursor::new(0, blocks, decoded.clone());
        let hits =
            maxscore_above_threshold_with_cancel(vec![cur], 5.0, false, &EntityFilter::All, None)
                .unwrap();
        assert_eq!(hits, vec![(9.0, 400)]);
        assert_eq!(
            decoded.load(AtomicOrdering::Relaxed),
            2,
            "threshold > 5.0 decodes only block 0 (bmax == 5.0) and block 21 (bmax == 9.0)"
        );
    }

    #[test]
    fn bmw_handles_doc_id_zero_gaps_mixed_cursors_and_u64_max_end() {
        let decoded = Arc::new(AtomicUsize::new(0));
        // Cursor 0 starts at doc_id 0, followed by a large gap and a block whose end is u64::MAX.
        let c0 = MockBlockCursor::new(
            0,
            vec![vec![(0, 4.0)], vec![(500, 0.2), (501, 0.2)]],
            decoded.clone(),
        )
        .with_custom_ends(vec![0, u64::MAX]);
        // Cursor 1 has a gap across doc 0 and starts at 500 with low score.
        let c1 = MockBlockCursor::new(1, vec![vec![(500, 0.1)]], decoded.clone());
        let got = maxscore_top_k(vec![c0, c1], 1, &EntityFilter::All).unwrap();
        assert_eq!(got, vec![(4.0, 0)]);
        // Block [500, u64::MAX] was skipped via `skip_end == u64::MAX => break` with 0 decodes!
        assert_eq!(decoded.load(AtomicOrdering::Relaxed), 1);

        // Exact inclusive threshold at doc 0.
        let decoded = Arc::new(AtomicUsize::new(0));
        let c0 = MockBlockCursor::new(0, vec![vec![(0, 4.0)], vec![(500, 0.2)]], decoded.clone())
            .with_custom_ends(vec![0, u64::MAX]);
        let hits =
            maxscore_above_threshold_with_cancel(vec![c0], 4.0, true, &EntityFilter::All, None)
                .unwrap();
        assert_eq!(hits, vec![(4.0, 0)]);
        assert_eq!(decoded.load(AtomicOrdering::Relaxed), 1);
    }

    #[test]
    fn bmw_ulp_boundary_and_cancellation() {
        let small = 1e-16_f64;
        let big = 1.0_f64;
        let canonical = (small + small) + big;
        let decoded = Arc::new(AtomicUsize::new(0));
        let make = || {
            vec![
                MockBlockCursor::new(0, vec![vec![(1, small)]], decoded.clone()),
                MockBlockCursor::new(1, vec![vec![(1, small)]], decoded.clone()),
                MockBlockCursor::new(2, vec![vec![(1, big)]], decoded.clone()),
            ]
        };

        let hits =
            maxscore_above_threshold_with_cancel(make(), canonical, true, &EntityFilter::All, None)
                .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1, 1);
        assert_eq!(hits[0].0.to_bits(), canonical.to_bits());

        let top = maxscore_top_k_with_floor_and_cancel(
            make(),
            1,
            Some((canonical, true)),
            &EntityFilter::All,
            None,
        )
        .unwrap();
        assert_eq!(top, hits);

        let sel = EntityFilter::from_sorted_ids(vec![1]);
        let top_sel =
            maxscore_top_k_with_floor_and_cancel(make(), 1, Some((canonical, true)), &sel, None)
                .unwrap();
        assert_eq!(top_sel, hits);

        // Cancellation flag set before entry returns Interrupted.
        let cancel = AtomicBool::new(true);
        let err =
            maxscore_top_k_with_cancel(make(), 1, &EntityFilter::All, Some(&cancel)).unwrap_err();
        assert!(matches!(err, DatabaseError::Interrupted));
    }

    #[test]
    fn bmw_randomized_exact_parity_against_brute_force() {
        struct SplitMix(u64);
        impl SplitMix {
            fn next(&mut self) -> u64 {
                self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
                let mut z = self.0;
                z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
                z ^ (z >> 31)
            }
            fn range(&mut self, n: usize) -> usize {
                (self.next() as usize) % n
            }
            fn f64_unit(&mut self) -> f64 {
                ((self.next() >> 11) as f64) / ((1u64 << 53) as f64)
            }
        }

        type TermBlocks = (u32, Vec<Vec<(u64, f64)>>);
        let mut rng = SplitMix(0xB10C_4A55_2026_0001);
        for case in 0..400usize {
            let num_terms = 1 + rng.range(5);
            let mut term_blocks: Vec<TermBlocks> = Vec::with_capacity(num_terms);
            let mut raw_terms: Vec<(u32, Vec<(u64, f64)>)> = Vec::with_capacity(num_terms);

            // Shuffle term_ids so canonical summation order differs from UB order.
            let mut tids: Vec<u32> = (0..num_terms as u32).collect();
            for i in (1..tids.len()).rev() {
                let j = rng.range(i + 1);
                tids.swap(i, j);
            }

            let mut max_doc = 0u64;
            for tid in tids {
                let num_blocks = 1 + rng.range(10);
                let mut doc = if rng.range(4) == 0 {
                    0
                } else {
                    rng.range(20) as u64
                };
                let mut blocks = Vec::with_capacity(num_blocks);
                let mut flat = Vec::new();
                for _ in 0..num_blocks {
                    let bsize = 1 + rng.range(12);
                    // Skew block amplitude sharply so BMW frequently skips blocks.
                    let amp = if rng.range(5) == 0 {
                        5.0 + rng.f64_unit() * 5.0
                    } else {
                        0.05 + rng.f64_unit() * 0.8
                    };
                    let mut blk = Vec::with_capacity(bsize);
                    for _ in 0..bsize {
                        let s = (0.01 + rng.f64_unit()) * amp;
                        blk.push((doc, s));
                        flat.push((doc, s));
                        max_doc = max_doc.max(doc);
                        doc += 1 + rng.range(4) as u64;
                    }
                    blocks.push(blk);
                    doc += rng.range(30) as u64;
                }
                term_blocks.push((tid, blocks));
                raw_terms.push((tid, flat));
            }

            let filter = match case % 4 {
                0 => EntityFilter::All,
                1 => {
                    // Selective sorted IDs (< 256)
                    let mut ids = Vec::new();
                    for d in 0..=max_doc {
                        if rng.range(5) == 0 && ids.len() < 40 {
                            ids.push(d);
                        }
                    }
                    EntityFilter::from_sorted_ids(ids)
                }
                2 => {
                    // Force Bitset path directly
                    let words_len = (max_doc as usize / 64) + 1;
                    let mut words = vec![0u64; words_len];
                    for d in 0..=max_doc {
                        if rng.range(2) == 0 {
                            words[(d as usize) >> 6] |= 1u64 << (d & 63);
                        }
                    }
                    EntityFilter::Bitset {
                        words: Arc::new(words),
                    }
                }
                _ => {
                    // SortedIds with > 0 elements (non-selective or selective)
                    let mut ids = Vec::new();
                    for d in 0..=max_doc {
                        if rng.range(3) == 0 {
                            ids.push(d);
                        }
                    }
                    EntityFilter::SortedIds(Arc::new(ids))
                }
            };

            let all_ranked = brute_force_rank(&raw_terms, &filter);
            let top_k = 1 + rng.range(15);

            let make_cursors = || {
                let ctr = Arc::new(AtomicUsize::new(0));
                term_blocks
                    .iter()
                    .map(|(tid, blks)| MockBlockCursor::new(*tid, blks.clone(), ctr.clone()))
                    .collect::<Vec<_>>()
            };

            let assert_bit_eq = |label: &str, got: &[(f64, u64)], exp: &[(f64, u64)]| {
                assert_eq!(
                    got.len(),
                    exp.len(),
                    "case {case} ({label}): len mismatch got={} exp={}",
                    got.len(),
                    exp.len()
                );
                for (idx, (&(gs, gd), &(es, ed))) in got.iter().zip(exp.iter()).enumerate() {
                    assert_eq!(
                        (gd, gs.to_bits()),
                        (ed, es.to_bits()),
                        "case {case} ({label}) idx {idx}: got=({gd}, {gs:?}) exp=({ed}, {es:?})"
                    );
                }
            };

            // 1. Plain top-k
            let got = maxscore_top_k(make_cursors(), top_k, &filter).unwrap();
            let exp: Vec<(f64, u64)> = all_ranked.iter().copied().take(top_k).collect();
            assert_bit_eq("top_k", &got, &exp);

            // 2. Threshold (exact doc score, strict & inclusive) + top-k with floor
            let threshold = if !all_ranked.is_empty() {
                all_ranked[rng.range(all_ranked.len())].0
            } else {
                0.5
            };
            let inclusive = case % 2 == 0;
            let exp_thr: Vec<(f64, u64)> = all_ranked
                .iter()
                .copied()
                .filter(|&(s, _)| {
                    if inclusive {
                        s >= threshold
                    } else {
                        s > threshold
                    }
                })
                .collect();

            let got_thr = maxscore_above_threshold_with_cancel(
                make_cursors(),
                threshold,
                inclusive,
                &filter,
                None,
            )
            .unwrap();
            assert_bit_eq("threshold", &got_thr, &exp_thr);

            let got_floor_topk = maxscore_top_k_with_floor_and_cancel(
                make_cursors(),
                top_k,
                Some((threshold, inclusive)),
                &filter,
                None,
            )
            .unwrap();
            let exp_floor_topk: Vec<(f64, u64)> = exp_thr.into_iter().take(top_k).collect();
            assert_bit_eq("floor_top_k", &got_floor_topk, &exp_floor_topk);
        }
    }
}
