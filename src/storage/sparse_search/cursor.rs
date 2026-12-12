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

/// Computes the BM25 term-frequency & document-length normalized weight for a single posting.
#[inline]
pub fn bm25_tf_norm(tf: u16, doc_len: u16, avgdl: f64, k1: f64, b: f64) -> f64 {
    let tf_f = tf as f64;
    let dl_f = doc_len as f64;
    let denom = tf_f + k1 * (1.0 - b + b * (dl_f / avgdl.max(1e-9)));
    if denom <= 0.0 {
        0.0
    } else {
        (tf_f * (k1 + 1.0)) / denom
    }
}

/// B+Tree-backed [`PostingCursor`] for a single BM25 term.
pub struct BptBm25Cursor {
    term_id: u32,
    iter: BptIter<14>,
    current: Option<(u64, u16, u16)>,
    idf_weight: f64,
    avgdl: f64,
    k1: f64,
    b: f64,
    upper_bound: f64,
}

impl BptBm25Cursor {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        term_id: u32,
        mut iter: BptIter<14>,
        idf_weight: f64,
        avgdl: f64,
        k1: f64,
        b: f64,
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
            avgdl,
            k1,
            b,
            upper_bound,
        })
    }
}

impl PostingCursor for BptBm25Cursor {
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
            Some((_, tf, dl)) => {
                self.idf_weight * bm25_tf_norm(tf, dl, self.avgdl, self.k1, self.b)
            }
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

/// Cancellable variant of [`maxscore_top_k`].
///
/// Checks `cancel` at entry and on every candidate document in both the MaxScore loop and
/// the selective-seek fast path, returning `Err(DatabaseError::Interrupted)` promptly.
pub fn maxscore_top_k_with_cancel<C: PostingCursor>(
    mut cursors: Vec<C>,
    top_k: usize,
    filter: &EntityFilter,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<(f64, u64)>> {
    check_cancel(cancel)?;
    if top_k == 0 || cursors.is_empty() {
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
    let mut prefix_ub = Vec::with_capacity(m);
    let mut acc = 0.0f64;
    for c in &cursors {
        acc += c.upper_bound();
        prefix_ub.push(acc);
    }

    // Fast path for highly selective sorted candidate lists: seek cursors directly to each target ID.
    if let Some(target_ids) = filter.selective_ids() {
        return selective_seek_top_k(&mut cursors, &prefix_ub, top_k, target_ids, cancel);
    }

    let mut heap: BinaryHeap<TopKEntry> = BinaryHeap::with_capacity(top_k.min(1024) + 1);
    let mut first_essential: usize = 0;

    while first_essential < m {
        check_cancel(cancel)?;
        // Find minimum doc_id across all essential cursors.
        let mut min_doc = u64::MAX;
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

        // Skip entities rejected by the pre-filter without touching non-essential lists.
        if !filter.contains(min_doc) {
            for c in &mut cursors[first_essential..m] {
                if c.doc_id() == Some(min_doc) {
                    c.next()?;
                }
            }
            continue;
        }

        // Accumulate score from essential cursors at `min_doc` and advance them.
        let mut score = 0.0f64;
        for c in &mut cursors[first_essential..m] {
            if c.doc_id() == Some(min_doc) {
                score += c.score_current();
                c.next()?;
            }
        }

        // Probe non-essential cursors from highest UB down to 0, pruning whenever impossible to beat theta.
        let theta = if heap.len() >= top_k {
            heap.peek().map_or(0.0, |w| w.score)
        } else {
            0.0
        };

        let mut pruned = false;
        let mut i = first_essential;
        while i > 0 {
            i -= 1;
            if heap.len() >= top_k && score + prefix_ub[i] < theta {
                pruned = true;
                break;
            }
            cursors[i].seek(min_doc)?;
            if cursors[i].doc_id() == Some(min_doc) {
                score += cursors[i].score_current();
            }
        }

        if !pruned {
            push_top_k(&mut heap, top_k, score, min_doc);

            if heap.len() >= top_k {
                let new_theta = heap.peek().map_or(0.0, |w| w.score);
                while first_essential < m && prefix_ub[first_essential] < new_theta {
                    first_essential += 1;
                }
            }
        }
    }

    Ok(finish_heap(heap))
}

fn selective_seek_top_k<C: PostingCursor>(
    cursors: &mut [C],
    prefix_ub: &[f64],
    top_k: usize,
    sorted_ids: &[u64],
    cancel: Option<&AtomicBool>,
) -> Result<Vec<(f64, u64)>> {
    let mut heap: BinaryHeap<TopKEntry> = BinaryHeap::with_capacity(top_k.min(1024) + 1);
    let m = cursors.len();

    for &doc_id in sorted_ids {
        check_cancel(cancel)?;
        let theta = if heap.len() >= top_k {
            heap.peek().map_or(0.0, |w| w.score)
        } else {
            0.0
        };

        let mut score = 0.0f64;
        let mut i = m;
        while i > 0 {
            i -= 1;
            if heap.len() >= top_k && score + prefix_ub[i] < theta {
                break;
            }
            cursors[i].seek(doc_id)?;
            if cursors[i].doc_id() == Some(doc_id) {
                score += cursors[i].score_current();
            }
        }

        if score > 0.0 {
            push_top_k(&mut heap, top_k, score, doc_id);
        }
    }

    Ok(finish_heap(heap))
}
