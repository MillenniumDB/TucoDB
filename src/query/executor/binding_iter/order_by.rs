use std::cmp::Ordering;

use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::{OperatorKind, PlanNode};
use crate::query::var::Var;

/// Minimum row count at which 8-bit LSB Radix Sort outperforms comparison sort on `(u64, u32)`.
const RADIX_THRESHOLD: usize = 2048;

/// Tracks whether a single sort-key column contains a homogeneous fast-path type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FastKeyKind {
    Unset,
    Int,
    Double,
    DateTime,
    String,
    Mixed,
}

impl FastKeyKind {
    #[inline]
    pub(crate) fn observe(&mut self, val: &Value) {
        let k = match val {
            Value::Int(_) => Self::Int,
            Value::Double(d) if !d.is_nan() => Self::Double,
            Value::DateTime(_) => Self::DateTime,
            Value::String(_) => Self::String,
            _ => Self::Mixed,
        };
        match *self {
            Self::Unset => *self = k,
            existing if existing == k => {}
            _ => *self = Self::Mixed,
        }
    }
}

/// Encodes a single `Value` into a big-endian sortable `u64` (bit-flipped when `!asc`) when it
/// matches the given homogeneous `FastKeyKind`.
#[inline]
pub(crate) fn encode_fast_key(val: &Value, kind: FastKeyKind, asc: bool) -> u64 {
    let raw = match (kind, val) {
        (FastKeyKind::Int, Value::Int(v)) => (*v as u64) ^ (1u64 << 63),
        (FastKeyKind::Double, Value::Double(d)) => {
            let norm = if *d == 0.0 { 0.0 } else { *d };
            u64::from_be_bytes(Value::encode_sortable_f64(norm))
        }
        (FastKeyKind::DateTime, Value::DateTime(dt)) => dt.to_u64() >> 12,
        (FastKeyKind::String, Value::String(s)) => string_prefix_u64(s.as_bytes()),
        _ => 0,
    };
    if asc { raw } else { !raw }
}

/// Packs the first 8 UTF-8 bytes of a string into a big-endian `u64` (zero-padded).
#[inline]
pub(crate) fn string_prefix_u64(bytes: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    let n = bytes.len().min(8);
    buf[..n].copy_from_slice(&bytes[..n]);
    u64::from_be_bytes(buf)
}

/// Compares two sort keys for `ORDER BY` in direction `asc`. `null` sorts after every other
/// value in both directions, so a top-K (e.g. by vector distance or similarity) never returns
/// rows that lack the key ahead of rows that have it.
#[inline]
pub(crate) fn order_cmp(a: &Value, b: &Value, asc: bool) -> Ordering {
    match (a.is_null(), b.is_null()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            let ord = a.sort_cmp(b);
            if asc { ord } else { ord.reverse() }
        }
    }
}

/// Compares two row slices according to `(var_id, ascending)` criteria.
#[inline]
pub(crate) fn cmp_rows(a: &[Value], b: &[Value], criteria: &[(usize, bool)]) -> Ordering {
    for &(var_id, asc) in criteria {
        let ord = order_cmp(&a[var_id], &b[var_id], asc);
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

/// 8-bit LSB Radix Sort over `(sortable_u64_key, row_idx)` pairs.
///
/// Automatically skips any byte position where `min_key ^ max_key` has all zero bits
/// (e.g., 24-bit integer ranges run in just 3 passes instead of 8).
pub(crate) fn radix_sort_u64_pairs(pairs: &mut Vec<(u64, u32)>) {
    let n = pairs.len();
    if n <= 1 {
        return;
    }

    // Single pass to detect already-sorted input and active byte mask (diff_mask)
    let mut diff_mask = 0u64;
    let first_key = pairs[0].0;
    let mut already_sorted = true;
    let mut prev = first_key;
    for &(k, _) in &pairs[1..] {
        diff_mask |= k ^ first_key;
        if k < prev {
            already_sorted = false;
        }
        prev = k;
    }
    if already_sorted || diff_mask == 0 {
        return;
    }

    let mut scratch = vec![(0u64, 0u32); n];
    let mut src_is_pairs = true;

    for byte_idx in 0..8u32 {
        let shift = byte_idx * 8;
        if ((diff_mask >> shift) & 0xFF) == 0 {
            continue;
        }

        let (src, dst) = if src_is_pairs {
            (pairs.as_slice(), scratch.as_mut_slice())
        } else {
            (scratch.as_slice(), pairs.as_mut_slice())
        };

        let mut counts = [0usize; 256];
        for &(k, _) in src {
            counts[((k >> shift) & 0xFF) as usize] += 1;
        }

        let mut offsets = [0usize; 256];
        let mut sum = 0usize;
        for b in 0..256 {
            offsets[b] = sum;
            sum += counts[b];
        }

        for &item in src {
            let bucket = ((item.0 >> shift) & 0xFF) as usize;
            dst[offsets[bucket]] = item;
            offsets[bucket] += 1;
        }

        src_is_pairs = !src_is_pairs;
    }

    if !src_is_pairs {
        std::mem::swap(pairs, &mut scratch);
    }
}

/// Optimized `ORDER BY` operator backed by a contiguous flat `Value` arena and compact
/// key-index sorting (`O(N)` LSB Radix Sort for homogeneous `Int`/`Double`/`DateTime`,
/// 8-byte prefix-accelerated unstable sort for `String`, and index-only unstable sort for
/// multi-key / mixed-type inputs).
///
/// When [`OrderBy::with_live_vars`] is configured by the optimizer, the arena stores ONLY
/// those live variable slots per row (skipping dead anonymous vars, intermediate join/filter
/// vars, and sibling `UNION`/`CALL` branch slots).
#[derive(Debug)]
pub struct OrderBy {
    child: Box<dyn BindingIter>,
    criteria: Vec<(Var, bool)>,
    criteria_ids: Vec<(usize, bool)>,
    /// Optional sorted, deduplicated `Var::id`s to preserve in `arena`.
    live_vars: Option<Vec<usize>>,
    /// `criteria_ids` remapped to compact offsets `0..live_vars.len()` when `live_vars` is set.
    compact_criteria_ids: Vec<(usize, bool)>,
    /// Whether the current execution is using compact `live_vars` storage.
    use_compact: bool,
    /// Contiguous arena storing `row_count * width` values in 1 allocation.
    arena: Vec<Value>,
    /// Sorted row indices into `arena` (`row i` spans `i * width .. (i + 1) * width`).
    order: Vec<u32>,
    width: usize,
    cursor: usize,
}

impl OrderBy {
    pub fn new(child: Box<dyn BindingIter>, criteria: Vec<(Var, bool)>) -> Self {
        let criteria_ids: Vec<(usize, bool)> =
            criteria.iter().map(|(v, asc)| (v.id, *asc)).collect();
        let compact_criteria_ids = criteria_ids.clone();
        Self {
            child,
            criteria,
            criteria_ids,
            live_vars: None,
            compact_criteria_ids,
            use_compact: false,
            arena: Vec::new(),
            order: Vec::new(),
            width: 0,
            cursor: 0,
        }
    }

    /// Restricts materialization to `live_vars` (always including every sort-key variable).
    pub fn with_live_vars(mut self, mut live_vars: Vec<usize>) -> Self {
        for &(vid, _) in &self.criteria_ids {
            live_vars.push(vid);
        }
        live_vars.sort_unstable();
        live_vars.dedup();
        self.compact_criteria_ids = self
            .criteria_ids
            .iter()
            .map(|&(vid, asc)| {
                let pos = live_vars
                    .binary_search(&vid)
                    .expect("sort criterion must be in live_vars");
                (pos, asc)
            })
            .collect();
        self.live_vars = Some(live_vars);
        self
    }
}

impl BindingIter for OrderBy {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.begin(ctx)?;
        self.arena.clear();
        self.order.clear();
        self.cursor = 0;

        let binding_len = ctx.binding.len();
        self.use_compact = self
            .live_vars
            .as_ref()
            .is_some_and(|lv| lv.len() < binding_len);
        let width = if self.use_compact {
            self.live_vars.as_ref().unwrap().len()
        } else {
            binding_len
        };
        self.width = width;

        let orig_single_key = if self.criteria_ids.len() == 1 {
            Some(self.criteria_ids[0])
        } else {
            None
        };
        let active_criteria = if self.use_compact {
            &self.compact_criteria_ids
        } else {
            &self.criteria_ids
        };
        let stored_single_key = if active_criteria.len() == 1 {
            Some(active_criteria[0])
        } else {
            None
        };

        let mut fast_kind = FastKeyKind::Unset;
        let mut row_count = 0usize;

        if self.use_compact {
            let live = self.live_vars.as_ref().unwrap();
            while self.child.next(ctx)? {
                ctx.check_interrupted()?;
                let slice = ctx.binding.as_slice();
                if let Some((key_id, _)) = orig_single_key
                    && fast_kind != FastKeyKind::Mixed
                {
                    fast_kind.observe(&slice[key_id]);
                }
                for &vid in live {
                    self.arena.push(slice[vid].clone());
                }
                row_count += 1;
            }
        } else {
            while self.child.next(ctx)? {
                ctx.check_interrupted()?;
                let slice = ctx.binding.as_slice();
                if let Some((key_id, _)) = orig_single_key
                    && fast_kind != FastKeyKind::Mixed
                {
                    fast_kind.observe(&slice[key_id]);
                }
                self.arena.extend_from_slice(slice);
                row_count += 1;
            }
        }

        if row_count == 0 {
            return Ok(());
        }
        if row_count == 1 {
            self.order.push(0);
            return Ok(());
        }

        let arena = &self.arena;
        match (stored_single_key, fast_kind) {
            (
                Some((key_id, asc)),
                FastKeyKind::Int | FastKeyKind::Double | FastKeyKind::DateTime,
            ) => {
                let mut keyed: Vec<(u64, u32)> = Vec::with_capacity(row_count);
                for idx in 0..row_count {
                    let k = encode_fast_key(&arena[idx * width + key_id], fast_kind, asc);
                    keyed.push((k, idx as u32));
                }
                if row_count >= RADIX_THRESHOLD {
                    radix_sort_u64_pairs(&mut keyed);
                } else {
                    keyed.sort_unstable_by_key(|&(k, _)| k);
                }
                self.order = keyed.into_iter().map(|(_, idx)| idx).collect();
            }
            (Some((key_id, asc)), FastKeyKind::String) => {
                let mut keyed: Vec<(u64, u32)> = Vec::with_capacity(row_count);
                for idx in 0..row_count {
                    let k = encode_fast_key(&arena[idx * width + key_id], FastKeyKind::String, asc);
                    keyed.push((k, idx as u32));
                }
                keyed.sort_unstable_by(|&(ka, ia), &(kb, ib)| {
                    let pcmp = ka.cmp(&kb);
                    if pcmp != Ordering::Equal {
                        return pcmp;
                    }
                    let va = &arena[ia as usize * width + key_id];
                    let vb = &arena[ib as usize * width + key_id];
                    order_cmp(va, vb, asc)
                });
                self.order = keyed.into_iter().map(|(_, idx)| idx).collect();
            }
            _ => {
                let mut indices: Vec<u32> = (0..row_count as u32).collect();
                indices.sort_unstable_by(|&ia, &ib| {
                    let sa = &arena[ia as usize * width..(ia as usize + 1) * width];
                    let sb = &arena[ib as usize * width..(ib as usize + 1) * width];
                    cmp_rows(sa, sb, active_criteria)
                });
                self.order = indices;
            }
        }

        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.cursor < self.order.len() {
            let row_idx = self.order[self.cursor] as usize;
            self.cursor += 1;
            let start = row_idx * self.width;
            let src = &mut self.arena[start..start + self.width];
            let dst = ctx.binding.as_mut_slice();
            if self.use_compact {
                let live = self.live_vars.as_ref().unwrap();
                for (&vid, s) in live.iter().zip(src.iter_mut()) {
                    dst[vid] = std::mem::replace(s, Value::Null);
                }
            } else {
                for (d, s) in dst.iter_mut().zip(src.iter_mut()) {
                    *d = std::mem::replace(s, Value::Null);
                }
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.child.assign_nulls(ctx);
    }

    fn explain(&self) -> PlanNode {
        let keys: Vec<String> = self
            .criteria
            .iter()
            .map(|(v, asc)| format!("{} {}", v, if *asc { "ASC" } else { "DESC" }))
            .collect();
        PlanNode::new("OrderBy")
            .with_details(keys.join(", "))
            .with_kind(OperatorKind::OrderBy)
            .with_child(self.child.explain())
    }
}
