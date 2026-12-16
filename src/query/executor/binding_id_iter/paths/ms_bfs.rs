//! Bit-parallel Multi-Source BFS (MS-BFS) for endpoint-only / existence-only `ANY` and
//! `ANY SHORTEST WALKS` Regular Path Queries.
//!
//! Packs up to 64 independent starting nodes into a single `u64` bitmask per vertex (or
//! `(node, dfa_state)` product vertex), sweeping CSR / B+Tree adjacency lists **once** per BFS
//! level for all 64 sources simultaneously:
//!
//! ```text
//! new_bits = cur_mask & !visited[v]
//! if new_bits != 0 {
//!     visited[v] |= new_bits
//!     next_mask[v] |= new_bits
//! }
//! ```
//!
//! Provides:
//! - [`MsBfsKernel`]: Reusable 64-wide bit-parallel BFS engine (specialized for both
//!   [`SingleLabelClosure`] and general multi-state [`RpqDfa`]), streaming `(source_bit, target)`
//!   lazily level-by-level so `LIMIT k` stops early.
//! - [`UnfixedMsBfs`]: Batches up to 64 seed nodes per sweep for unfixed `(?a)=[RPQ]=>(?b)`.
//! - [`MsBfsJoinId`]: Batches up to 64 `lhs` rows per sweep for `IndexNestedLoopPlan` joins
//!   whose `rhs` is an eligible half-bound `PathPlan`.

use crate::catalog::Value;
use crate::catalog::ids::LabelId;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::paths::automaton::{RpqDfa, SingleLabelClosure};
use crate::query::executor::binding_id_iter::paths::index_provider::{
    AllNodesIter, PathIndexProvider, StartNodeIter,
};
use crate::query::executor::binding_id_iter::paths::{FxHashMap, FxHashSet};
use crate::query::explain::{OperatorKind, PlanEstimate, PlanNode};
use crate::query::var::Var;

/// Maximum dense `u64` mask table size: 2M slots × 8 B = 16 MiB.
const MAX_DENSE_MASK_SLOTS: usize = 2_097_152;

/// Promote from an L1-resident `FxHashMap` to a flat `Vec<u64>` once a batch touches this many
/// distinct slots.
const MASK_PROMOTE_THRESHOLD: usize = 256;

/// Adaptive `u64` bitmask table with sparse dirty-index clearing (`O(touched)` on small/sparse
/// batches, SIMD `fill(0)` on large closures) and safe hash fallback when key space exceeds 16 MiB.
#[derive(Debug)]
struct DirtyMaskTable {
    upper_bound: u64,
    repr: MaskTableRepr,
}

#[derive(Debug)]
enum MaskTableRepr {
    Small(FxHashMap<u64, u64>),
    Dense {
        values: Vec<u64>,
        dirty: Vec<u32>,
        dirty_limit: usize,
        dirty_overflow: bool,
    },
    LargeHash(FxHashMap<u64, u64>),
}

impl DirtyMaskTable {
    fn new(upper_bound: u64) -> Self {
        Self {
            upper_bound,
            repr: MaskTableRepr::Small(FxHashMap::default()),
        }
    }

    fn reset(&mut self, upper_bound: u64) {
        match &mut self.repr {
            MaskTableRepr::Small(map) => {
                map.clear();
                self.upper_bound = upper_bound;
            }
            MaskTableRepr::Dense {
                values,
                dirty,
                dirty_overflow,
                ..
            } => {
                if upper_bound <= self.upper_bound {
                    if *dirty_overflow {
                        values.fill(0);
                        *dirty_overflow = false;
                    } else {
                        for &idx in dirty.iter() {
                            values[idx as usize] = 0;
                        }
                        dirty.clear();
                    }
                } else if (upper_bound as usize) <= MAX_DENSE_MASK_SLOTS {
                    let n = (upper_bound as usize).max(1);
                    self.repr = MaskTableRepr::Dense {
                        values: vec![0u64; n],
                        dirty: Vec::new(),
                        dirty_limit: (n / 8).max(64),
                        dirty_overflow: false,
                    };
                    self.upper_bound = upper_bound;
                } else {
                    self.repr = MaskTableRepr::LargeHash(FxHashMap::default());
                    self.upper_bound = upper_bound;
                }
            }
            MaskTableRepr::LargeHash(map) => {
                map.clear();
                self.upper_bound = upper_bound;
            }
        }
    }

    #[inline]
    fn get(&self, key: u64) -> u64 {
        match &self.repr {
            MaskTableRepr::Dense { values, .. } => {
                if key < self.upper_bound {
                    values[key as usize]
                } else {
                    0
                }
            }
            MaskTableRepr::Small(map) | MaskTableRepr::LargeHash(map) => {
                map.get(&key).copied().unwrap_or(0)
            }
        }
    }

    /// Bitwise ORs `bits` into `table[key]` (`bits` must be non-zero).
    #[inline]
    fn or_assign(&mut self, key: u64, bits: u64) {
        debug_assert!(bits != 0);
        match &mut self.repr {
            MaskTableRepr::Dense {
                values,
                dirty,
                dirty_limit,
                dirty_overflow,
            } => {
                if key < self.upper_bound {
                    let idx = key as usize;
                    let old = values[idx];
                    if old == 0 && !*dirty_overflow {
                        if dirty.len() < *dirty_limit {
                            dirty.push(idx as u32);
                        } else {
                            dirty.clear();
                            *dirty_overflow = true;
                        }
                    }
                    values[idx] = old | bits;
                    return;
                }
                self.demote_to_hash(key, bits);
            }
            MaskTableRepr::LargeHash(map) => {
                *map.entry(key).or_insert(0) |= bits;
            }
            MaskTableRepr::Small(map) => {
                let entry = map.entry(key).or_insert(0);
                *entry |= bits;
                if map.len() >= MASK_PROMOTE_THRESHOLD {
                    self.try_promote();
                }
            }
        }
    }

    /// Combines `get` + `or_assign`: returns the newly set bits (`bits & !old`), updating the
    /// table only if `new_bits != 0`.
    #[inline]
    fn insert_new_bits(&mut self, key: u64, bits: u64) -> u64 {
        match &mut self.repr {
            MaskTableRepr::Dense {
                values,
                dirty,
                dirty_limit,
                dirty_overflow,
            } => {
                if key < self.upper_bound {
                    let idx = key as usize;
                    let old = values[idx];
                    let new_bits = bits & !old;
                    if new_bits != 0 {
                        if old == 0 && !*dirty_overflow {
                            if dirty.len() < *dirty_limit {
                                dirty.push(idx as u32);
                            } else {
                                dirty.clear();
                                *dirty_overflow = true;
                            }
                        }
                        values[idx] = old | new_bits;
                    }
                    return new_bits;
                }
                self.demote_to_hash(key, bits);
                bits
            }
            MaskTableRepr::LargeHash(map) => {
                let entry = map.entry(key).or_insert(0);
                let new_bits = bits & !*entry;
                *entry |= new_bits;
                new_bits
            }
            MaskTableRepr::Small(map) => {
                let entry = map.entry(key).or_insert(0);
                let new_bits = bits & !*entry;
                if new_bits != 0 {
                    *entry |= new_bits;
                    if map.len() >= MASK_PROMOTE_THRESHOLD {
                        self.try_promote();
                    }
                }
                new_bits
            }
        }
    }

    /// Drains all non-zero `(key, mask)` entries into `out` while simultaneously zeroing the
    /// table in one pass. Returns `true` if `out` is already sorted in strictly ascending `key`
    /// order (allowing callers to skip sorting on dense levels).
    fn drain_nonzero(&mut self, out: &mut Vec<(u64, u64)>) -> bool {
        out.clear();
        match &mut self.repr {
            MaskTableRepr::Small(map) | MaskTableRepr::LargeHash(map) => {
                out.reserve(map.len());
                for (k, v) in map.drain() {
                    if v != 0 {
                        out.push((k, v));
                    }
                }
                out.len() <= 1
            }
            MaskTableRepr::Dense {
                values,
                dirty,
                dirty_overflow,
                ..
            } => {
                if !*dirty_overflow {
                    out.reserve(dirty.len());
                    for &idx in dirty.iter() {
                        let i = idx as usize;
                        let val = values[i];
                        values[i] = 0;
                        if val != 0 {
                            out.push((idx as u64, val));
                        }
                    }
                    dirty.clear();
                    out.len() <= 1
                } else {
                    for (i, slot) in values.iter_mut().enumerate() {
                        let val = *slot;
                        if val != 0 {
                            *slot = 0;
                            out.push((i as u64, val));
                        }
                    }
                    *dirty_overflow = false;
                    true
                }
            }
        }
    }

    #[cold]
    fn try_promote(&mut self) {
        if self.upper_bound == 0 || self.upper_bound as usize > MAX_DENSE_MASK_SLOTS {
            let old = match std::mem::replace(
                &mut self.repr,
                MaskTableRepr::LargeHash(FxHashMap::default()),
            ) {
                MaskTableRepr::Small(m) => m,
                _ => unreachable!(),
            };
            self.repr = MaskTableRepr::LargeHash(old);
            return;
        }
        let MaskTableRepr::Small(map) = &self.repr else {
            return;
        };
        if map.keys().any(|&k| k >= self.upper_bound) {
            return;
        }
        let n = self.upper_bound as usize;
        let dirty_limit = (n / 8).max(64);
        let mut values = vec![0u64; n];
        let mut dirty = Vec::with_capacity(map.len());
        let mut dirty_overflow = false;
        for (&k, &v) in map {
            if v != 0 {
                let idx = k as usize;
                values[idx] = v;
                if !dirty_overflow {
                    if dirty.len() < dirty_limit {
                        dirty.push(idx as u32);
                    } else {
                        dirty.clear();
                        dirty_overflow = true;
                    }
                }
            }
        }
        self.repr = MaskTableRepr::Dense {
            values,
            dirty,
            dirty_limit,
            dirty_overflow,
        };
    }

    #[cold]
    fn demote_to_hash(&mut self, extra_key: u64, extra_bits: u64) {
        let mut map = FxHashMap::default();
        if let MaskTableRepr::Dense {
            values,
            dirty,
            dirty_overflow,
            ..
        } = &self.repr
        {
            if !*dirty_overflow {
                for &idx in dirty {
                    let v = values[idx as usize];
                    if v != 0 {
                        map.insert(idx as u64, v);
                    }
                }
            } else {
                for (i, &v) in values.iter().enumerate() {
                    if v != 0 {
                        map.insert(i as u64, v);
                    }
                }
            }
        }
        *map.entry(extra_key).or_insert(0) |= extra_bits;
        self.repr = MaskTableRepr::LargeHash(map);
    }
}

#[derive(Debug)]
struct GeneralMsBfsState {
    dfa: RpqDfa,
    multiple_final: bool,
    reached_final: DirtyMaskTable,
    emit_mask: DirtyMaskTable,
    /// `(dfa_state, node_id, active_mask)` frontier sorted by `(dfa_state, node_id)`.
    cur_states: Vec<(u32, u64, u64)>,
    /// Staging buffer for draining `next_mask` packed `(node_id * total_states + dfa_state, mask)`.
    next_raw: Vec<(u64, u64)>,
}

#[derive(Debug)]
enum MsBfsMode {
    SingleLabel(SingleLabelClosure),
    General(Box<GeneralMsBfsState>),
}

/// Reusable 64-wide bit-parallel Multi-Source BFS engine.
///
/// Accepts a batch of up to 64 source node IDs via [`start_batch`](Self::start_batch) and lazily
/// streams `(source_bit_idx, target_node_id)` pairs via [`next_pair`](Self::next_pair), expanding
/// one BFS depth at a time so `LIMIT k` stops early without exploring deeper levels.
#[derive(Debug)]
pub struct MsBfsKernel {
    provider: PathIndexProvider,
    mode: MsBfsMode,
    visited: DirtyMaskTable,
    next_mask: DirtyMaskTable,
    cur_nodes: Vec<(u64, u64)>,
    emit_buf: Vec<(u64, u64)>,
    emit_idx: usize,
    cur_emit_node: u64,
    cur_emit_mask: u64,
    using_cur_nodes_for_emit: bool,
    cur_sorted: bool,
    batch_exhausted: bool,
}

impl MsBfsKernel {
    pub fn new(provider: PathIndexProvider, dfa: RpqDfa) -> Self {
        let upper = provider.node_id_upper_bound();
        if let Some(slc) = dfa.single_label_closure() {
            Self {
                provider,
                mode: MsBfsMode::SingleLabel(slc),
                visited: DirtyMaskTable::new(upper),
                next_mask: DirtyMaskTable::new(upper),
                cur_nodes: Vec::new(),
                emit_buf: Vec::new(),
                emit_idx: 0,
                cur_emit_node: 0,
                cur_emit_mask: 0,
                using_cur_nodes_for_emit: false,
                cur_sorted: true,
                batch_exhausted: true,
            }
        } else {
            let total_states = dfa.total_states as u64;
            let prod_upper = upper.saturating_mul(total_states);
            let multiple_final = dfa.total_final_states > 1;
            Self {
                provider,
                mode: MsBfsMode::General(Box::new(GeneralMsBfsState {
                    dfa,
                    multiple_final,
                    reached_final: DirtyMaskTable::new(if multiple_final { upper } else { 0 }),
                    emit_mask: DirtyMaskTable::new(upper),
                    cur_states: Vec::new(),
                    next_raw: Vec::new(),
                })),
                visited: DirtyMaskTable::new(prod_upper),
                next_mask: DirtyMaskTable::new(prod_upper),
                cur_nodes: Vec::new(),
                emit_buf: Vec::new(),
                emit_idx: 0,
                cur_emit_node: 0,
                cur_emit_mask: 0,
                using_cur_nodes_for_emit: false,
                cur_sorted: true,
                batch_exhausted: true,
            }
        }
    }

    pub fn is_single_label(&self) -> bool {
        matches!(self.mode, MsBfsMode::SingleLabel(_))
    }

    /// Initializes a new 64-wide bit-parallel BFS batch for `sources` (`1 <= sources.len() <= 64`).
    pub fn start_batch(&mut self, sources: &[u64]) -> Result<()> {
        debug_assert!(!sources.is_empty() && sources.len() <= 64);
        let upper = self.provider.node_id_upper_bound();
        self.emit_buf.clear();
        self.emit_idx = 0;
        self.cur_emit_node = 0;
        self.cur_emit_mask = 0;
        self.batch_exhausted = false;

        match &mut self.mode {
            MsBfsMode::SingleLabel(slc) => {
                self.visited.reset(upper);
                self.next_mask.reset(upper);
                if slc.nullable {
                    for (bit_idx, &s) in sources.iter().enumerate() {
                        let bit = 1u64 << bit_idx;
                        if self.visited.get(s) == 0 && !self.provider.node_exists(s)? {
                            continue;
                        }
                        self.visited.or_assign(s, bit);
                        self.next_mask.or_assign(s, bit);
                    }
                    self.cur_sorted = self.next_mask.drain_nonzero(&mut self.cur_nodes);
                    // Depth-0 self matches ARE `cur_nodes` — emit them directly without copying.
                    self.using_cur_nodes_for_emit = true;
                } else {
                    for (bit_idx, &s) in sources.iter().enumerate() {
                        let bit = 1u64 << bit_idx;
                        // Do NOT mark `s` in `visited` at depth 0 so cycles `s -> ... -> s` match.
                        self.next_mask.or_assign(s, bit);
                    }
                    self.cur_sorted = self.next_mask.drain_nonzero(&mut self.cur_nodes);
                    self.using_cur_nodes_for_emit = false;
                }
                if self.cur_nodes.is_empty() {
                    self.batch_exhausted = true;
                }
            }
            MsBfsMode::General(gen_state) => {
                let GeneralMsBfsState {
                    dfa,
                    multiple_final,
                    reached_final,
                    emit_mask,
                    cur_states,
                    next_raw,
                } = gen_state.as_mut();
                let total_states = dfa.total_states as u64;
                let prod_upper = upper.saturating_mul(total_states);
                self.visited.reset(prod_upper);
                self.next_mask.reset(prod_upper);
                if *multiple_final {
                    reached_final.reset(upper);
                }
                emit_mask.reset(upper);
                cur_states.clear();
                self.using_cur_nodes_for_emit = false;

                let start_state = dfa.start_state;
                let start_is_final = dfa.is_final_state[start_state as usize];

                for (bit_idx, &s) in sources.iter().enumerate() {
                    let bit = 1u64 << bit_idx;
                    let packed = s * total_states + start_state as u64;
                    if start_is_final {
                        if self.visited.get(packed) == 0 && !self.provider.node_exists(s)? {
                            continue;
                        }
                        emit_mask.or_assign(s, bit);
                        if *multiple_final {
                            reached_final.or_assign(s, bit);
                        }
                    }
                    self.visited.or_assign(packed, bit);
                    self.next_mask.or_assign(packed, bit);
                }

                self.next_mask.drain_nonzero(next_raw);
                cur_states.reserve(next_raw.len());
                for &(packed, mask) in next_raw.iter() {
                    let node_id = packed / total_states;
                    let dfa_state = (packed % total_states) as u32;
                    cur_states.push((dfa_state, node_id, mask));
                }
                if start_is_final {
                    emit_mask.drain_nonzero(&mut self.emit_buf);
                }
                if cur_states.is_empty() {
                    self.batch_exhausted = true;
                }
            }
        }

        Ok(())
    }

    /// Expands one full BFS level across all active sources in the current batch.
    /// Returns `Ok(true)` if the frontier produced new reachable targets (or deeper states to
    /// explore), `Ok(false)` when the batch is completely exhausted.
    fn expand_next_level(&mut self) -> Result<bool> {
        self.emit_idx = 0;

        match &mut self.mode {
            MsBfsMode::SingleLabel(slc) => {
                if self.cur_nodes.is_empty() {
                    return Ok(false);
                }
                if !self.cur_sorted && self.cur_nodes.len() >= 2 {
                    self.cur_nodes.sort_unstable_by_key(|&(u, _)| u);
                }
                let first_u = self.cur_nodes[0].0;
                let last_u = self.cur_nodes[self.cur_nodes.len() - 1].0;
                let mut cursor = self.provider.sorted_label_cursor(
                    slc.label_id,
                    slc.inverse,
                    first_u,
                    last_u,
                )?;

                let visited = &mut self.visited;
                let next_mask = &mut self.next_mask;
                if let (
                    MaskTableRepr::Dense {
                        values: vis_vals,
                        dirty: vis_dirty,
                        dirty_limit: vis_limit,
                        dirty_overflow: vis_overflow,
                    },
                    MaskTableRepr::Dense {
                        values: next_vals,
                        dirty: next_dirty,
                        dirty_limit: next_limit,
                        dirty_overflow: next_overflow,
                    },
                ) = (&mut visited.repr, &mut next_mask.repr)
                    && visited.upper_bound == next_mask.upper_bound
                {
                    let upper = visited.upper_bound;
                    let mut out_of_bounds: Option<(u64, u64)> = None;
                    cursor.scan_all_sorted::<true, _, _, _>(
                        &self.cur_nodes,
                        |&(u, _)| u,
                        |&(_, u_mask), v, _| {
                            if v >= upper {
                                out_of_bounds = Some((v, u_mask));
                                return false;
                            }
                            let idx = v as usize;
                            let old = vis_vals[idx];
                            let new_bits = u_mask & !old;
                            if new_bits != 0 {
                                if old == 0 && !*vis_overflow {
                                    if vis_dirty.len() < *vis_limit {
                                        vis_dirty.push(idx as u32);
                                    } else {
                                        vis_dirty.clear();
                                        *vis_overflow = true;
                                    }
                                }
                                vis_vals[idx] = old | new_bits;
                                let old_next = next_vals[idx];
                                if old_next == 0 && !*next_overflow {
                                    if next_dirty.len() < *next_limit {
                                        next_dirty.push(idx as u32);
                                    } else {
                                        next_dirty.clear();
                                        *next_overflow = true;
                                    }
                                }
                                next_vals[idx] = old_next | new_bits;
                            }
                            true
                        },
                    )?;
                    if let Some((v, u_mask)) = out_of_bounds {
                        // Extremely rare defensive fallback: demote & rescan this level safely.
                        let new_bits = visited.insert_new_bits(v, u_mask);
                        if new_bits != 0 {
                            next_mask.or_assign(v, new_bits);
                        }
                        let mut fallback_cursor = self.provider.sorted_label_cursor(
                            slc.label_id,
                            slc.inverse,
                            first_u,
                            last_u,
                        )?;
                        fallback_cursor.scan_all_sorted::<true, _, _, _>(
                            &self.cur_nodes,
                            |&(u, _)| u,
                            |&(_, m), dst, _| {
                                let nb = visited.insert_new_bits(dst, m);
                                if nb != 0 {
                                    next_mask.or_assign(dst, nb);
                                }
                                true
                            },
                        )?;
                    }
                } else {
                    cursor.scan_all_sorted::<true, _, _, _>(
                        &self.cur_nodes,
                        |&(u, _)| u,
                        |&(_, u_mask), v, _| {
                            let new_bits = visited.insert_new_bits(v, u_mask);
                            if new_bits != 0 {
                                next_mask.or_assign(v, new_bits);
                            }
                            true
                        },
                    )?;
                }

                self.cur_sorted = self.next_mask.drain_nonzero(&mut self.cur_nodes);
                self.using_cur_nodes_for_emit = true;
                Ok(!self.cur_nodes.is_empty())
            }
            MsBfsMode::General(gen_state) => {
                let GeneralMsBfsState {
                    dfa,
                    multiple_final,
                    reached_final,
                    emit_mask,
                    cur_states,
                    next_raw,
                } = gen_state.as_mut();
                self.emit_buf.clear();
                self.using_cur_nodes_for_emit = false;
                let total_states = dfa.total_states as u64;

                while !cur_states.is_empty() {
                    if cur_states.len() >= 2 {
                        cur_states.sort_unstable_by_key(|&(s, u, _)| (s, u));
                    }

                    let mut pos = 0;
                    while pos < cur_states.len() {
                        let s = cur_states[pos].0;
                        let run_start = pos;
                        pos += 1;
                        while pos < cur_states.len() && cur_states[pos].0 == s {
                            pos += 1;
                        }
                        let run = &cur_states[run_start..pos];
                        let first_u = run[0].1;
                        let last_u = run[run.len() - 1].1;

                        for t in &dfa.from_to_connections[s as usize] {
                            let target_state = t.to;
                            let target_is_final = dfa.is_final_state[target_state as usize];
                            let mut cursor = self.provider.sorted_label_cursor(
                                t.label_id,
                                t.inverse,
                                first_u,
                                last_u,
                            )?;
                            let visited = &mut self.visited;
                            let next_mask = &mut self.next_mask;
                            let mult = *multiple_final;
                            cursor.scan_all_sorted::<true, _, _, _>(
                                run,
                                |&(_, u, _)| u,
                                |&(_, _, u_mask), v, _| {
                                    let packed = v * total_states + target_state as u64;
                                    let new_bits = visited.insert_new_bits(packed, u_mask);
                                    if new_bits != 0 {
                                        next_mask.or_assign(packed, new_bits);
                                        if target_is_final {
                                            let emit_bits = if mult {
                                                reached_final.insert_new_bits(v, new_bits)
                                            } else {
                                                new_bits
                                            };
                                            if emit_bits != 0 {
                                                emit_mask.or_assign(v, emit_bits);
                                            }
                                        }
                                    }
                                    true
                                },
                            )?;
                        }
                    }

                    self.next_mask.drain_nonzero(next_raw);
                    cur_states.clear();
                    cur_states.reserve(next_raw.len());
                    for &(packed, mask) in next_raw.iter() {
                        let node_id = packed / total_states;
                        let dfa_state = (packed % total_states) as u32;
                        cur_states.push((dfa_state, node_id, mask));
                    }

                    emit_mask.drain_nonzero(&mut self.emit_buf);
                    if !self.emit_buf.is_empty() {
                        return Ok(true);
                    }
                    // No accepting states discovered at this depth (e.g. `:A / :B` depth 1);
                    // keep advancing levels until either accepting targets appear or frontier empties.
                }

                Ok(false)
            }
        }
    }

    /// Streams the next `(source_bit_idx, target_node_id)` pair from the active batch.
    #[inline]
    pub fn next_pair(&mut self, ctx: &ExecutionContext) -> Result<Option<(usize, u64)>> {
        loop {
            if self.cur_emit_mask != 0 {
                let bit = self.cur_emit_mask.trailing_zeros() as usize;
                self.cur_emit_mask &= self.cur_emit_mask - 1;
                return Ok(Some((bit, self.cur_emit_node)));
            }

            let buf = if self.using_cur_nodes_for_emit {
                &self.cur_nodes
            } else {
                &self.emit_buf
            };
            if self.emit_idx < buf.len() {
                let (node, mask) = buf[self.emit_idx];
                self.emit_idx += 1;
                self.cur_emit_node = node;
                self.cur_emit_mask = mask;
                continue;
            }

            if self.batch_exhausted {
                return Ok(None);
            }

            ctx.check_interrupted()?;
            if !self.expand_next_level()? {
                self.batch_exhausted = true;
                return Ok(None);
            }
        }
    }
}

/// Bit-parallel Multi-Source BFS join operator replacing `IndexNestedLoopJoinId` when `rhs` is
/// a half-bound endpoint-only / existence-only `ANY` or `ANY SHORTEST WALKS` `PathPlan`.
///
/// Pulls up to 64 rows at a time from `lhs`, snapshots their `BindingId` bytes into a contiguous
/// scratch buffer, runs one 64-wide bit-parallel BFS sweep via [`MsBfsKernel`], and streams every
/// `(lhs_row, reached_target)` match lazily.
#[derive(Debug)]
pub struct MsBfsJoinId {
    lhs: Box<dyn BindingIdIter>,
    start_var: Var,
    end_var: Var,
    path_var: Option<Var>,
    reversed: bool,
    description: String,
    estimate: Option<PlanEstimate>,

    kernel: MsBfsKernel,
    lhs_exhausted: bool,
    row_len: usize,
    /// Flat byte buffer holding up to 64 snapshots of `ctx.binding_id` (`64 * row_len`).
    lhs_flat: Vec<u8>,
    batch_sources: Vec<u64>,
    has_active_batch: bool,
}

impl MsBfsJoinId {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        lhs: Box<dyn BindingIdIter>,
        provider: PathIndexProvider,
        dfa: RpqDfa,
        start_var: Var,
        end_var: Var,
        path_var: Option<Var>,
        reversed: bool,
        description: String,
        estimate: Option<PlanEstimate>,
    ) -> Self {
        Self {
            lhs,
            start_var,
            end_var,
            path_var,
            reversed,
            description,
            estimate,
            kernel: MsBfsKernel::new(provider, dfa),
            lhs_exhausted: false,
            row_len: 0,
            lhs_flat: Vec::new(),
            batch_sources: Vec::with_capacity(64),
            has_active_batch: false,
        }
    }

    fn load_next_batch(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.lhs_exhausted {
            self.has_active_batch = false;
            return Ok(false);
        }

        self.batch_sources.clear();
        let row_len = self.row_len;
        while self.batch_sources.len() < 64 {
            if !self.lhs.next(ctx)? {
                self.lhs_exhausted = true;
                break;
            }
            let idx = self.batch_sources.len();
            let dst = &mut self.lhs_flat[idx * row_len..(idx + 1) * row_len];
            dst.copy_from_slice(ctx.binding_id.as_slice());
            let src_id = ctx.binding_id.read6(self.start_var.binding_id_pos);
            self.batch_sources.push(src_id);
        }

        if self.batch_sources.is_empty() {
            self.has_active_batch = false;
            return Ok(false);
        }

        self.kernel.start_batch(&self.batch_sources)?;
        self.has_active_batch = true;
        Ok(true)
    }
}

impl BindingIdIter for MsBfsJoinId {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.lhs.begin(ctx)?;
        self.lhs_exhausted = false;
        self.has_active_batch = false;
        self.row_len = ctx.binding_id.len();
        let needed = 64 * self.row_len;
        if self.lhs_flat.len() < needed {
            self.lhs_flat.resize(needed, 0);
        }
        self.load_next_batch(ctx)?;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            if !self.has_active_batch {
                return Ok(false);
            }
            if let Some((bit, target_node)) = self.kernel.next_pair(ctx)? {
                let row_len = self.row_len;
                let src_slice = &self.lhs_flat[bit * row_len..(bit + 1) * row_len];
                ctx.binding_id.as_mut_slice().copy_from_slice(src_slice);
                ctx.binding_id.write6(self.end_var.binding_id_pos, target_node);
                return Ok(true);
            }
            if !self.load_next_batch(ctx)? {
                return Ok(false);
            }
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.lhs.assign_nulls(ctx);
        ctx.binding_id.fill_zeros(self.end_var.binding_id_pos, 6);
        if let Some(pv) = &self.path_var {
            ctx.binding_id.fill_zeros(pv.binding_id_pos, 4);
            ctx.binding.set(pv, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let dir = if self.reversed { "reverse" } else { "forward" };
        let kind = if self.kernel.is_single_label() {
            "ms-bfs, single-label"
        } else {
            "ms-bfs"
        };
        PlanNode::new("PathBfsEnumMsJoin")
            .with_details(format!("{} [{}, {}]", self.description, kind, dir))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
            .with_child(self.lhs.explain())
    }
}

#[derive(Debug)]
enum UnfixedSeedSource {
    Transitions {
        transitions: Vec<(LabelId, bool)>,
        idx: usize,
        iter: Option<StartNodeIter>,
        visited: FxHashSet<u64>,
    },
    AllNodes {
        iter: Option<AllNodesIter>,
    },
}

/// Bit-parallel Multi-Source BFS operator for unfixed endpoint-only / existence-only `ANY` and
/// `ANY SHORTEST WALKS` RPQs (`(?a)=[RPQ]=>(?b)` with `?a != ?b`).
///
/// Batches up to 64 distinct seed nodes per graph sweep instead of launching one independent BFS
/// per starting node.
#[derive(Debug)]
pub struct UnfixedMsBfs {
    provider: PathIndexProvider,
    start_var: Var,
    end_var: Var,
    path_var: Option<Var>,
    reversed: bool,
    seed: UnfixedSeedSource,
    kernel: MsBfsKernel,
    batch_sources: Vec<u64>,
    has_active_batch: bool,
    description: String,
    estimate: Option<PlanEstimate>,
}

impl UnfixedMsBfs {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: PathIndexProvider,
        dfa: RpqDfa,
        start_var: Var,
        end_var: Var,
        path_var: Option<Var>,
        reversed: bool,
        description: String,
        estimate: Option<PlanEstimate>,
    ) -> Self {
        let seed = if dfa.is_final_state[dfa.start_state as usize] {
            UnfixedSeedSource::AllNodes { iter: None }
        } else {
            let mut seen = FxHashSet::default();
            let mut transitions = Vec::new();
            for t in &dfa.from_to_connections[dfa.start_state as usize] {
                let key = (t.label_id, t.inverse);
                if seen.insert(key) {
                    transitions.push(key);
                }
            }
            UnfixedSeedSource::Transitions {
                transitions,
                idx: 0,
                iter: None,
                visited: FxHashSet::default(),
            }
        };
        let kernel = MsBfsKernel::new(provider.clone(), dfa);
        Self {
            provider,
            start_var,
            end_var,
            path_var,
            reversed,
            seed,
            kernel,
            batch_sources: Vec::with_capacity(64),
            has_active_batch: false,
            description,
            estimate,
        }
    }

    fn next_seed_node(&mut self) -> Result<Option<u64>> {
        match &mut self.seed {
            UnfixedSeedSource::AllNodes { iter } => {
                if iter.is_none() {
                    *iter = Some(self.provider.all_nodes()?);
                }
                iter.as_mut().unwrap().next_node()
            }
            UnfixedSeedSource::Transitions {
                transitions,
                idx,
                iter,
                visited,
            } => {
                let single_transition = transitions.len() <= 1;
                loop {
                    if iter.is_none() {
                        if *idx >= transitions.len() {
                            return Ok(None);
                        }
                        let (lid, inv) = transitions[*idx];
                        *iter = Some(self.provider.start_nodes(lid, inv)?);
                    }
                    if let Some(node_id) = iter.as_mut().unwrap().next_node()? {
                        if single_transition || visited.insert(node_id) {
                            return Ok(Some(node_id));
                        }
                    } else {
                        *iter = None;
                        *idx += 1;
                    }
                }
            }
        }
    }

    fn load_next_batch(&mut self) -> Result<bool> {
        self.batch_sources.clear();
        while self.batch_sources.len() < 64 {
            match self.next_seed_node()? {
                Some(node_id) => self.batch_sources.push(node_id),
                None => break,
            }
        }
        if self.batch_sources.is_empty() {
            self.has_active_batch = false;
            return Ok(false);
        }
        self.kernel.start_batch(&self.batch_sources)?;
        self.has_active_batch = true;
        Ok(true)
    }
}

impl BindingIdIter for UnfixedMsBfs {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.has_active_batch = false;
        match &mut self.seed {
            UnfixedSeedSource::AllNodes { iter } => *iter = None,
            UnfixedSeedSource::Transitions {
                idx,
                iter,
                visited,
                ..
            } => {
                *idx = 0;
                *iter = None;
                visited.clear();
            }
        }
        self.load_next_batch()?;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            if !self.has_active_batch {
                return Ok(false);
            }
            if let Some((bit, target_node)) = self.kernel.next_pair(ctx)? {
                let start_node = self.batch_sources[bit];
                ctx.binding_id
                    .write6(self.start_var.binding_id_pos, start_node);
                ctx.binding_id.write6(self.end_var.binding_id_pos, target_node);
                return Ok(true);
            }
            if !self.load_next_batch()? {
                return Ok(false);
            }
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        ctx.binding_id.fill_zeros(self.start_var.binding_id_pos, 6);
        ctx.binding_id.fill_zeros(self.end_var.binding_id_pos, 6);
        if let Some(pv) = &self.path_var {
            ctx.binding_id.fill_zeros(pv.binding_id_pos, 4);
            ctx.binding.set(pv, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let seed_mode = match &self.seed {
            UnfixedSeedSource::AllNodes { .. } => "all-nodes",
            UnfixedSeedSource::Transitions { .. } => "label-seeded",
        };
        let dir = if self.reversed { "reverse" } else { "forward" };
        PlanNode::new("UnfixedComposite")
            .with_details(format!("{} [ms-bfs, {}, {}]", self.description, seed_mode, dir))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}
