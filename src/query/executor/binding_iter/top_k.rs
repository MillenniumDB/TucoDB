use std::cmp::Ordering;
use std::collections::HashSet;

use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::executor::binding_iter::order_by::{
    FastKeyKind, cmp_rows, encode_fast_key, radix_sort_u64_pairs,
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

/// Fused `ORDER BY ... LIMIT K [OFFSET O]` operator with adaptive execution strategies:
/// - `keep == 1`: zero-heap linear min/max scan (compare-before-clone)
/// - `2 <= keep <= 1024`: bounded 4-ary max-heap with compare-before-clone and in-place slot reuse
/// - `keep > 1024`: buffered chunked Quickselect (`select_nth_unstable_by`) over a flat arena
/// - Optional `distinct_vars`: `O(K)` deduplication for `RETURN DISTINCT ... ORDER BY ... LIMIT K`
#[derive(Debug)]
pub struct TopK {
    child: Box<dyn BindingIter>,
    criteria: Vec<(Var, bool)>,
    criteria_ids: Vec<(usize, bool)>,
    /// When non-empty, deduplicates rows by these projected variable IDs in `O(K)` memory.
    distinct_var_ids: Vec<usize>,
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
        let criteria_ids = criteria.iter().map(|(v, asc)| (v.id, *asc)).collect();
        Self {
            child,
            criteria,
            criteria_ids,
            distinct_var_ids: Vec::new(),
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
        self
    }

    fn run_limit_one(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        let criteria_ids = &self.criteria_ids;
        let single_key = if criteria_ids.len() == 1 {
            Some(criteria_ids[0])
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
                    Some((k, asc)) => {
                        let ord = incoming[k]
                            .partial_cmp(&cur_best[k])
                            .unwrap_or(Ordering::Equal);
                        if asc {
                            ord == Ordering::Less
                        } else {
                            ord == Ordering::Greater
                        }
                    }
                    None => cmp_rows(incoming, cur_best, criteria_ids) == Ordering::Less,
                },
            };
            if replace {
                match &mut best {
                    Some(slot) => slot.clone_from_slice(incoming),
                    None => best = Some(incoming.to_vec()),
                }
            }
        }
        if let Some(row) = best {
            self.materialized.push(row);
        }
        Ok(())
    }

    fn run_heap_4ary(&mut self, ctx: &mut ExecutionContext, keep: usize) -> Result<()> {
        let criteria_ids = &self.criteria_ids;
        let single_key = if criteria_ids.len() == 1 {
            Some(criteria_ids[0])
        } else {
            None
        };

        let mut heap: Vec<Vec<Value>> = Vec::with_capacity(keep);
        let mut heapified = false;

        while self.child.next(ctx)? {
            ctx.check_interrupted()?;
            let incoming = ctx.binding.as_slice();
            if heap.len() < keep {
                heap.push(incoming.to_vec());
                if heap.len() == keep {
                    build_heap_4ary(&mut heap, |a, b| cmp_rows(a, b, criteria_ids));
                    heapified = true;
                }
                continue;
            }

            // Compare incoming directly against worst root BEFORE any allocation or clone!
            let is_better = match single_key {
                Some((k, asc)) => {
                    let ord = incoming[k]
                        .partial_cmp(&heap[0][k])
                        .unwrap_or(Ordering::Equal);
                    if asc {
                        ord == Ordering::Less
                    } else {
                        ord == Ordering::Greater
                    }
                }
                None => cmp_rows(incoming, &heap[0], criteria_ids) == Ordering::Less,
            };

            if is_better {
                // Reuse heap[0]'s Vec<Value> allocation in-place and sift down once
                heap[0].clone_from_slice(incoming);
                sift_down_4ary(&mut heap, 0, |a, b| cmp_rows(a, b, criteria_ids));
            }
        }

        let _ = heapified;
        heap.sort_unstable_by(|a, b| cmp_rows(a, b, criteria_ids));
        self.materialized = heap
            .into_iter()
            .skip(self.offset)
            .take(self.limit)
            .collect();
        Ok(())
    }

    fn run_distinct_heap(&mut self, ctx: &mut ExecutionContext, keep: usize) -> Result<()> {
        let criteria_ids = &self.criteria_ids;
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
                heap.push((incoming.to_vec(), proj_key));
                if heap.len() == keep {
                    build_heap_4ary(&mut heap, |a, b| cmp_rows(&a.0, &b.0, criteria_ids));
                }
                continue;
            }

            // Fast rejection BEFORE touching HashSet or cloning!
            if cmp_rows(incoming, &heap[0].0, criteria_ids) != Ordering::Less {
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
            heap[0].0.clone_from_slice(incoming);
            heap[0].1 = proj_key;
            sift_down_4ary(&mut heap, 0, |a, b| cmp_rows(&a.0, &b.0, criteria_ids));
        }

        heap.sort_unstable_by(|a, b| cmp_rows(&a.0, &b.0, criteria_ids));
        self.materialized = heap
            .into_iter()
            .skip(self.offset)
            .take(self.limit)
            .map(|(row, _)| row)
            .collect();
        Ok(())
    }

    fn run_chunked_quickselect(&mut self, ctx: &mut ExecutionContext, keep: usize) -> Result<()> {
        let width = ctx.binding.len();
        let criteria_ids = &self.criteria_ids;
        let single_key = if criteria_ids.len() == 1 {
            Some(criteria_ids[0])
        } else {
            None
        };

        let chunk_cap = keep.saturating_mul(2).max(keep.saturating_add(4096));
        let mut arena: Vec<Value> = Vec::with_capacity(chunk_cap.min(65_536) * width);
        let mut fast_kind = FastKeyKind::Unset;
        let mut row_count = 0usize;

        let compact_arena = |arena: &mut Vec<Value>,
                             row_count: &mut usize,
                             fast_kind: FastKeyKind,
                             keep: usize| {
            let n = *row_count;
            if n <= keep {
                return;
            }
            let winners: Vec<u32> = match (single_key, fast_kind) {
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
                        cmp_rows(sa, sb, criteria_ids)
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
            if let Some((key_id, _)) = single_key
                && fast_kind != FastKeyKind::Mixed
            {
                fast_kind.observe(&slice[key_id]);
            }
            arena.extend_from_slice(slice);
            row_count += 1;
            if row_count >= chunk_cap {
                compact_arena(&mut arena, &mut row_count, fast_kind, keep);
            }
        }

        if row_count == 0 {
            return Ok(());
        }

        let ordered_winners: Vec<u32> = match (single_key, fast_kind) {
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
                        cmp_rows(sa, sb, criteria_ids)
                    });
                    indices.truncate(keep);
                }
                indices.sort_unstable_by(|&ia, &ib| {
                    let sa = &arena[ia as usize * width..(ia as usize + 1) * width];
                    let sb = &arena[ib as usize * width..(ib as usize + 1) * width];
                    cmp_rows(sa, sb, criteria_ids)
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
            for (d, s) in dst.iter_mut().zip(src.iter_mut()) {
                *d = std::mem::replace(s, Value::Null);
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
