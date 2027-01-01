use std::cmp::Ordering;
use std::collections::HashSet;

use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::executor::binding_iter::order_by::{
    FastKeyKind, cmp_rows, encode_fast_key, order_cmp, radix_sort_u64_pairs,
};
use crate::query::explain::{OperatorKind, PlanNode};
use crate::query::var::Var;

/// Threshold above which `TopK` switches from a bounded 4-ary max-heap to buffered chunked
/// Quickselect (`select_nth_unstable_by`) so large-K queries run in `O(N + K log K)`.
const HEAP_MAX_KEEP: usize = 1024;

/// 4-ary max-heap sift-down over `heap[start..]` where the *worst* (largest in desired order)
/// element sits at index `0`.
#[inline]
fn sift_down_4ary<T, F>(heap: &mut [T], mut idx: usize, mut cmp_desired: F)
where
    F: FnMut(&T, &T) -> Ordering,
{
    let len = heap.len();
    loop {
        let first_child = (idx << 2) + 1;
        if first_child >= len {
            break;
        }
        let end = (first_child + 4).min(len);
        let mut worst_child = first_child;
        for c in (first_child + 1)..end {
            if cmp_desired(&heap[c], &heap[worst_child]) == Ordering::Greater {
                worst_child = c;
            }
        }
        if cmp_desired(&heap[worst_child], &heap[idx]) == Ordering::Greater {
            heap.swap(idx, worst_child);
            idx = worst_child;
        } else {
            break;
        }
    }
}

/// Bottom-up `O(K)` 4-ary max-heap construction.
fn build_heap_4ary<T, F>(heap: &mut [T], mut cmp_desired: F)
where
    F: FnMut(&T, &T) -> Ordering,
{
    if heap.len() <= 1 {
        return;
    }
    let last_parent = (heap.len() - 2) >> 2;
    for idx in (0..=last_parent).rev() {
        sift_down_4ary(heap, idx, &mut cmp_desired);
    }
}

/// Compares an incoming full-`Binding` row against a stored (possibly compact) row.
#[inline]
fn cmp_incoming_vs_stored(
    incoming: &[Value],
    stored: &[Value],
    orig_criteria: &[(usize, bool)],
    stored_criteria: &[(usize, bool)],
) -> Ordering {
    for (&(in_id, asc), &(st_id, _)) in orig_criteria.iter().zip(stored_criteria) {
        let ord = order_cmp(&incoming[in_id], &stored[st_id], asc);
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

#[inline]
fn copy_row_new(incoming: &[Value], live: Option<&[usize]>) -> Vec<Value> {
    match live {
        Some(lv) => {
            let mut row = Vec::with_capacity(lv.len());
            for &vid in lv {
                row.push(incoming[vid].clone());
            }
            row
        }
        None => incoming.to_vec(),
    }
}

#[inline]
fn copy_row_in_place(dst: &mut Vec<Value>, incoming: &[Value], live: Option<&[usize]>) {
    match live {
        Some(lv) => {
            dst.clear();
            for &vid in lv {
                dst.push(incoming[vid].clone());
            }
        }
        None => dst.clone_from_slice(incoming),
    }
}

/// Fused `ORDER BY ... LIMIT K [OFFSET O]` operator with adaptive execution strategies:
/// - `keep == 1`: zero-heap linear min/max scan (compare-before-clone)
/// - `2 <= keep <= 1024`: bounded 4-ary max-heap with compare-before-clone and in-place slot reuse
/// - `keep > 1024`: buffered chunked Quickselect (`select_nth_unstable_by`) over a flat arena
/// - Optional `distinct_vars`: `O(K)` deduplication for `RETURN DISTINCT ... ORDER BY ... LIMIT K`
/// - Optional `live_vars`: projects stored heap/arena rows to only live variables
#[derive(Debug)]
pub struct TopK {
    child: Box<dyn BindingIter>,
    criteria: Vec<(Var, bool)>,
    criteria_ids: Vec<(usize, bool)>,
    /// When non-empty, deduplicates rows by these projected variable IDs in `O(K)` memory.
    distinct_var_ids: Vec<usize>,
    /// Optional sorted, deduplicated `Var::id`s to preserve in stored heap/arena rows.
    live_vars: Option<Vec<usize>>,
    /// `criteria_ids` remapped to compact offsets when `live_vars` is active.
    compact_criteria_ids: Vec<(usize, bool)>,
    use_compact: bool,
    offset: usize,
    limit: usize,
    materialized: Vec<Vec<Value>>,
    cursor: usize,
}

impl TopK {
    pub fn new(
        child: Box<dyn BindingIter>,
        criteria: Vec<(Var, bool)>,
        offset: usize,
        limit: usize,
    ) -> Self {
        let criteria_ids: Vec<(usize, bool)> =
            criteria.iter().map(|(v, asc)| (v.id, *asc)).collect();
        let compact_criteria_ids = criteria_ids.clone();
        Self {
            child,
            criteria,
            criteria_ids,
            distinct_var_ids: Vec::new(),
            live_vars: None,
            compact_criteria_ids,
            use_compact: false,
            offset,
            limit,
            materialized: Vec::new(),
            cursor: 0,
        }
    }

    /// Enables `O(K)` distinct deduplication on `distinct_vars` (valid when `ORDER BY` depends
    /// only on the projected distinct variables).
    pub fn with_distinct(mut self, distinct_vars: Vec<Var>) -> Self {
        self.distinct_var_ids = distinct_vars.into_iter().map(|v| v.id).collect();
        self.rebuild_compact_indices();
        self
    }

    /// Restricts stored heap/arena rows to `live_vars` (always including every sort-key and
    /// distinct variable).
    pub fn with_live_vars(mut self, live_vars: Vec<usize>) -> Self {
        self.live_vars = Some(live_vars);
        self.rebuild_compact_indices();
        self
    }

    fn rebuild_compact_indices(&mut self) {
        let Some(live) = self.live_vars.as_mut() else {
            self.compact_criteria_ids = self.criteria_ids.clone();
            return;
        };
        for &(vid, _) in &self.criteria_ids {
            live.push(vid);
        }
        for &vid in &self.distinct_var_ids {
            live.push(vid);
        }
        live.sort_unstable();
        live.dedup();
        self.compact_criteria_ids = self
            .criteria_ids
            .iter()
            .map(|&(vid, asc)| {
                let pos = live
                    .binary_search(&vid)
                    .expect("sort criterion must be in live_vars");
                (pos, asc)
            })
            .collect();
    }

    fn run_limit_one(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        let orig_criteria = &self.criteria_ids;
        let live = if self.use_compact {
            self.live_vars.as_deref()
        } else {
            None
        };
        let stored_criteria = if self.use_compact {
            &self.compact_criteria_ids
        } else {
            &self.criteria_ids
        };
        let single_key = if orig_criteria.len() == 1 {
            Some((orig_criteria[0].0, stored_criteria[0].0, orig_criteria[0].1))
        } else {
            None
        };

        let mut best: Option<Vec<Value>> = None;
        while self.child.next(ctx)? {
            ctx.check_interrupted()?;
            let incoming = ctx.binding.as_slice();
            let replace = match &best {
                None => true,
                Some(cur_best) => match single_key {
                    Some((in_k, st_k, asc)) => {
                        order_cmp(&incoming[in_k], &cur_best[st_k], asc) == Ordering::Less
                    }
                    None => {
                        cmp_incoming_vs_stored(incoming, cur_best, orig_criteria, stored_criteria)
                            == Ordering::Less
                    }
                },
            };
            if replace {
                match &mut best {
                    Some(slot) => copy_row_in_place(slot, incoming, live),
                    None => best = Some(copy_row_new(incoming, live)),
                }
            }
        }
        if let Some(row) = best {
            self.materialized.push(row);
        }
        Ok(())
    }

    fn run_heap_4ary(&mut self, ctx: &mut ExecutionContext, keep: usize) -> Result<()> {
        let orig_criteria = &self.criteria_ids;
        let live = if self.use_compact {
            self.live_vars.as_deref()
        } else {
            None
        };
        let stored_criteria = if self.use_compact {
            &self.compact_criteria_ids
        } else {
            &self.criteria_ids
        };
        let single_key = if orig_criteria.len() == 1 {
            Some((orig_criteria[0].0, stored_criteria[0].0, orig_criteria[0].1))
        } else {
            None
        };

        let mut heap: Vec<Vec<Value>> = Vec::with_capacity(keep);
        let mut heapified = false;

        while self.child.next(ctx)? {
            ctx.check_interrupted()?;
            let incoming = ctx.binding.as_slice();
            if heap.len() < keep {
                heap.push(copy_row_new(incoming, live));
                if heap.len() == keep {
                    build_heap_4ary(&mut heap, |a, b| cmp_rows(a, b, stored_criteria));
                    heapified = true;
                }
                continue;
            }

            // Compare incoming directly against worst root BEFORE any allocation or clone!
            let is_better = match single_key {
                Some((in_k, st_k, asc)) => {
                    order_cmp(&incoming[in_k], &heap[0][st_k], asc) == Ordering::Less
                }
                None => {
                    cmp_incoming_vs_stored(incoming, &heap[0], orig_criteria, stored_criteria)
                        == Ordering::Less
                }
            };

            if is_better {
                // Reuse heap[0]'s Vec<Value> allocation in-place and sift down once
                copy_row_in_place(&mut heap[0], incoming, live);
                sift_down_4ary(&mut heap, 0, |a, b| cmp_rows(a, b, stored_criteria));
            }
        }

        let _ = heapified;
        heap.sort_unstable_by(|a, b| cmp_rows(a, b, stored_criteria));
        self.materialized = heap
            .into_iter()
            .skip(self.offset)
            .take(self.limit)
            .collect();
        Ok(())
    }

    fn run_distinct_heap(&mut self, ctx: &mut ExecutionContext, keep: usize) -> Result<()> {
        let orig_criteria = &self.criteria_ids;
        let live = if self.use_compact {
            self.live_vars.as_deref()
        } else {
            None
        };
        let stored_criteria = if self.use_compact {
            &self.compact_criteria_ids
        } else {
            &self.criteria_ids
        };
        let distinct_ids = &self.distinct_var_ids;
        // `keep` is OFFSET + LIMIT from the query and can be huge: reserve no more than the
        // bounded-heap size and let the heap grow with the rows actually kept.
        let mut heap: Vec<(Vec<Value>, Vec<Value>)> = Vec::with_capacity(keep.min(HEAP_MAX_KEEP));
        let mut in_heap: HashSet<Vec<Value>> = HashSet::with_capacity(keep.min(4096));
        let mut key_buf: Vec<Value> = Vec::with_capacity(distinct_ids.len());

        while self.child.next(ctx)? {
            ctx.check_interrupted()?;
            let incoming = ctx.binding.as_slice();

            if heap.len() < keep {
                key_buf.clear();
                for &id in distinct_ids {
                    key_buf.push(incoming[id].clone());
                }
                if in_heap.contains(&key_buf) {
                    continue;
                }
                let proj_key = key_buf.clone();
                in_heap.insert(proj_key.clone());
                heap.push((copy_row_new(incoming, live), proj_key));
                if heap.len() == keep {
                    build_heap_4ary(&mut heap, |a, b| cmp_rows(&a.0, &b.0, stored_criteria));
                }
                continue;
            }

            // Fast rejection BEFORE touching HashSet or cloning!
            if cmp_incoming_vs_stored(incoming, &heap[0].0, orig_criteria, stored_criteria)
                != Ordering::Less
            {
                continue;
            }

            key_buf.clear();
            for &id in distinct_ids {
                key_buf.push(incoming[id].clone());
            }
            if in_heap.contains(&key_buf) {
                continue;
            }

            // Evict worst root from HashSet and reuse its Vec<Value> slot in-place
            in_heap.remove(&heap[0].1);
            let proj_key = key_buf.clone();
            in_heap.insert(proj_key.clone());
            copy_row_in_place(&mut heap[0].0, incoming, live);
            heap[0].1 = proj_key;
            sift_down_4ary(&mut heap, 0, |a, b| cmp_rows(&a.0, &b.0, stored_criteria));
        }

        heap.sort_unstable_by(|a, b| cmp_rows(&a.0, &b.0, stored_criteria));
        self.materialized = heap
            .into_iter()
            .skip(self.offset)
            .take(self.limit)
            .map(|(row, _)| row)
            .collect();
        Ok(())
    }

    fn run_chunked_quickselect(&mut self, ctx: &mut ExecutionContext, keep: usize) -> Result<()> {
        let live = if self.use_compact {
            self.live_vars.as_deref()
        } else {
            None
        };
        let width = live.map_or(ctx.binding.len(), |lv| lv.len());
        let orig_single_key = if self.criteria_ids.len() == 1 {
            Some(self.criteria_ids[0])
        } else {
            None
        };
        let stored_criteria = if self.use_compact {
            &self.compact_criteria_ids
        } else {
            &self.criteria_ids
        };
        let stored_single_key = if stored_criteria.len() == 1 {
            Some(stored_criteria[0])
        } else {
            None
        };

        let chunk_cap = keep.saturating_mul(2).max(keep.saturating_add(4096));
        let mut arena: Vec<Value> = Vec::with_capacity(chunk_cap.min(65_536) * width);
        let mut fast_kind = FastKeyKind::Unset;
        let mut row_count = 0usize;

        let compact_arena =
            |arena: &mut Vec<Value>, row_count: &mut usize, fast_kind: FastKeyKind, keep: usize| {
                let n = *row_count;
                if n <= keep {
                    return;
                }
                let winners: Vec<u32> = match (stored_single_key, fast_kind) {
                    (
                        Some((key_id, asc)),
                        FastKeyKind::Int | FastKeyKind::Double | FastKeyKind::DateTime,
                    ) => {
                        let mut keyed: Vec<(u64, u32)> = (0..n)
                            .map(|i| {
                                (
                                    encode_fast_key(&arena[i * width + key_id], fast_kind, asc),
                                    i as u32,
                                )
                            })
                            .collect();
                        keyed.select_nth_unstable_by_key(keep - 1, |&(k, _)| k);
                        keyed.truncate(keep);
                        keyed.into_iter().map(|(_, idx)| idx).collect()
                    }
                    _ => {
                        let mut indices: Vec<u32> = (0..n as u32).collect();
                        indices.select_nth_unstable_by(keep - 1, |&ia, &ib| {
                            let sa = &arena[ia as usize * width..(ia as usize + 1) * width];
                            let sb = &arena[ib as usize * width..(ib as usize + 1) * width];
                            cmp_rows(sa, sb, stored_criteria)
                        });
                        indices.truncate(keep);
                        indices
                    }
                };

                let mut compacted = Vec::with_capacity(winners.len() * width);
                for idx in winners {
                    let start = idx as usize * width;
                    for v in &mut arena[start..start + width] {
                        compacted.push(std::mem::replace(v, Value::Null));
                    }
                }
                *arena = compacted;
                *row_count = keep;
            };

        while self.child.next(ctx)? {
            ctx.check_interrupted()?;
            let slice = ctx.binding.as_slice();
            if let Some((key_id, _)) = orig_single_key
                && fast_kind != FastKeyKind::Mixed
            {
                fast_kind.observe(&slice[key_id]);
            }
            match live {
                Some(lv) => {
                    for &vid in lv {
                        arena.push(slice[vid].clone());
                    }
                }
                None => arena.extend_from_slice(slice),
            }
            row_count += 1;
            if row_count >= chunk_cap {
                compact_arena(&mut arena, &mut row_count, fast_kind, keep);
            }
        }

        if row_count == 0 {
            return Ok(());
        }

        let ordered_winners: Vec<u32> = match (stored_single_key, fast_kind) {
            (
                Some((key_id, asc)),
                FastKeyKind::Int | FastKeyKind::Double | FastKeyKind::DateTime,
            ) => {
                let mut keyed: Vec<(u64, u32)> = (0..row_count)
                    .map(|i| {
                        (
                            encode_fast_key(&arena[i * width + key_id], fast_kind, asc),
                            i as u32,
                        )
                    })
                    .collect();
                if keyed.len() > keep {
                    keyed.select_nth_unstable_by_key(keep - 1, |&(k, _)| k);
                    keyed.truncate(keep);
                }
                if keyed.len() >= 2048 {
                    radix_sort_u64_pairs(&mut keyed);
                } else {
                    keyed.sort_unstable_by_key(|&(k, _)| k);
                }
                keyed.into_iter().map(|(_, idx)| idx).collect()
            }
            _ => {
                let mut indices: Vec<u32> = (0..row_count as u32).collect();
                if indices.len() > keep {
                    indices.select_nth_unstable_by(keep - 1, |&ia, &ib| {
                        let sa = &arena[ia as usize * width..(ia as usize + 1) * width];
                        let sb = &arena[ib as usize * width..(ib as usize + 1) * width];
                        cmp_rows(sa, sb, stored_criteria)
                    });
                    indices.truncate(keep);
                }
                indices.sort_unstable_by(|&ia, &ib| {
                    let sa = &arena[ia as usize * width..(ia as usize + 1) * width];
                    let sb = &arena[ib as usize * width..(ib as usize + 1) * width];
                    cmp_rows(sa, sb, stored_criteria)
                });
                indices
            }
        };

        self.materialized = ordered_winners
            .into_iter()
            .skip(self.offset)
            .take(self.limit)
            .map(|idx| {
                let start = idx as usize * width;
                let mut row = Vec::with_capacity(width);
                for v in &mut arena[start..start + width] {
                    row.push(std::mem::replace(v, Value::Null));
                }
                row
            })
            .collect();
        Ok(())
    }
}

impl BindingIter for TopK {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.begin(ctx)?;
        self.materialized.clear();
        self.cursor = 0;

        if self.limit == 0 {
            return Ok(());
        }

        let binding_len = ctx.binding.len();
        self.use_compact = self
            .live_vars
            .as_ref()
            .is_some_and(|lv| lv.len() < binding_len);

        let keep = self.offset.saturating_add(self.limit);
        if !self.distinct_var_ids.is_empty() {
            self.run_distinct_heap(ctx, keep)
        } else if keep == 1 {
            self.run_limit_one(ctx)
        } else if keep <= HEAP_MAX_KEEP {
            self.run_heap_4ary(ctx, keep)
        } else {
            self.run_chunked_quickselect(ctx, keep)
        }
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.cursor < self.materialized.len() {
            let src = &mut self.materialized[self.cursor];
            self.cursor += 1;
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
        let mode = if !self.distinct_var_ids.is_empty() {
            " | distinct"
        } else {
            ""
        };
        PlanNode::new("TopK")
            .with_details(format!(
                "{} | limit={}, offset={}{}",
                keys.join(", "),
                self.limit,
                self.offset,
                mode
            ))
            .with_kind(OperatorKind::TopK {
                offset: self.offset,
                limit: self.limit,
            })
            .with_child(self.child.explain())
    }
}
