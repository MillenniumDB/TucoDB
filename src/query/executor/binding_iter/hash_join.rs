use std::collections::HashMap;

use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding::Binding;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::var::Var;

/// Join semantics supported by [`HashJoin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashJoinKind {
    Inner,
    LeftOuter,
    Semi,
    Anti,
}

/// Build-and-probe Hash Join operating on materialized `Value` tuples.
///
/// Supports arbitrary `(left_key, right_key)` equi-join pairs (including property-value joins
/// such as `?a.city == ?b.city`). Pairs match when every key pair is `==`: null matches null,
/// NaN matches nothing, numbers match across types. The table is keyed by a coarser hash key
/// (see `HashJoin::fill_key`) and each candidate in a bucket is confirmed with `==`.
///
/// Build-side rows are projected to only `right_keys ∪ right_out_vars` and packed into a single
/// flat `Vec<Value>` arena (`build_arena`), avoiding full-`Binding` copies and per-row heap
/// allocations on both build and probe sides.
#[derive(Debug)]
pub struct HashJoin {
    left: Box<dyn BindingIter>,
    right: Box<dyn BindingIter>,
    left_keys: Vec<Var>,
    right_keys: Vec<Var>,
    left_key_ids: Vec<usize>,
    /// Deduplicated `Var::id`s stored per build row (`right_keys ∪ right_out_vars`).
    stored_right_vars: Vec<usize>,
    /// For each `right_keys[i]`, its compact offset inside a build row (`0..build_width`).
    right_key_slots: Vec<usize>,
    /// For each `right_out_vars[i]`, `(compact_offset, target_var_id)`.
    right_out_slots: Vec<(usize, usize)>,
    kind: HashJoinKind,
    /// When `true` (default, matching MQL `==`), `Null` is an ordinary join key so
    /// `null == null` matches. When `false` (pattern-variable `OPTIONAL` / `Semi` / `Anti`
    /// joins), a `Null` key never matches anything.
    match_nulls: bool,
    /// Flat arena holding `build_row_count * stored_right_vars.len()` values.
    build_arena: Vec<Value>,
    /// Maps normalized hash key -> build row indices into `build_arena`.
    hash_table: HashMap<Vec<Value>, Vec<u32>>,
    /// Reusable scratch buffer for hash key extraction (avoids per-row `Vec` allocations).
    probe_key_buf: Vec<Value>,
    /// Saved probe row; populated ONLY when a probe row matches > 1 build rows.
    saved_left: Binding,
    /// Reusable scratch buffer holding matching build row indices for the current probe row.
    match_rows: Vec<u32>,
    match_cursor: usize,
}

impl HashJoin {
    pub fn new(
        left: Box<dyn BindingIter>,
        right: Box<dyn BindingIter>,
        left_keys: Vec<Var>,
        right_keys: Vec<Var>,
        right_out_vars: Vec<Var>,
        kind: HashJoinKind,
    ) -> Self {
        assert_eq!(left_keys.len(), right_keys.len());

        let left_key_ids: Vec<usize> = left_keys.iter().map(|v| v.id).collect();
        let mut stored_right_vars: Vec<usize> =
            Vec::with_capacity(right_keys.len() + right_out_vars.len());
        let mut slot_of = |var_id: usize| -> usize {
            if let Some(pos) = stored_right_vars.iter().position(|&id| id == var_id) {
                pos
            } else {
                let pos = stored_right_vars.len();
                stored_right_vars.push(var_id);
                pos
            }
        };

        let right_key_slots: Vec<usize> = right_keys.iter().map(|v| slot_of(v.id)).collect();
        let right_out_slots: Vec<(usize, usize)> = right_out_vars
            .iter()
            .map(|v| (slot_of(v.id), v.id))
            .collect();

        let key_len = left_keys.len();
        Self {
            left,
            right,
            left_keys,
            right_keys,
            left_key_ids,
            stored_right_vars,
            right_key_slots,
            right_out_slots,
            kind,
            match_nulls: true,
            build_arena: Vec::new(),
            hash_table: HashMap::new(),
            probe_key_buf: Vec::with_capacity(key_len),
            saved_left: Binding::new(0),
            match_rows: Vec::new(),
            match_cursor: 0,
        }
    }

    pub fn with_match_nulls(mut self, match_nulls: bool) -> Self {
        self.match_nulls = match_nulls;
        self
    }

    /// Populates `out` with the coarse hash key of `slice` over `key_ids`: values equal under
    /// `==` always get equal hash keys, and equal hash keys only mean "candidate" (see
    /// [`HashJoin::keys_match`]). Returns `false` when the row can never match (a NaN key, or
    /// a `Null` key with `match_nulls == false`).
    #[inline]
    fn fill_key(
        slice: &[Value],
        key_ids: &[usize],
        match_nulls: bool,
        out: &mut Vec<Value>,
    ) -> bool {
        out.clear();
        for &kid in key_ids {
            let val = match &slice[kid] {
                Value::Null if !match_nulls => return false,
                Value::Double(d) if d.is_nan() => return false,
                Value::Double(d) => Value::Double(*d),
                Value::Int(i) => Value::Double(*i as f64),
                Value::Decimal(d) => Value::Double(d.to_f64()),
                v => v.clone(),
            };
            out.push(val);
        }
        true
    }

    /// Whether a probe row and a same-bucket build row really join: every key pair is `==`.
    #[inline]
    fn keys_match(&self, left_slice: &[Value], build_row_idx: u32) -> bool {
        let width = self.stored_right_vars.len();
        let base = build_row_idx as usize * width;
        let right_row = &self.build_arena[base..base + width];
        self.left_key_ids
            .iter()
            .zip(&self.right_key_slots)
            .all(|(&l_id, &r_slot)| left_slice[l_id].query_eq(&right_row[r_slot]))
    }

    #[inline]
    fn apply_right_row(&self, dst: &mut Binding, build_row_idx: u32) {
        let width = self.stored_right_vars.len();
        let base = build_row_idx as usize * width;
        let right_row = &self.build_arena[base..base + width];
        for &(r_slot, target_id) in &self.right_out_slots {
            dst.set_by_id(target_id, right_row[r_slot].clone());
        }
    }

    #[inline]
    fn null_right_vars(&self, dst: &mut Binding) {
        for &(_, target_id) in &self.right_out_slots {
            dst.set_by_id(target_id, Value::Null);
        }
    }

    #[inline]
    fn save_left(&mut self, binding: &Binding) {
        if self.saved_left.len() != binding.len() {
            self.saved_left = binding.clone();
        } else {
            self.saved_left
                .as_mut_slice()
                .clone_from_slice(binding.as_slice());
        }
    }
}

impl BindingIter for HashJoin {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.hash_table.clear();
        self.build_arena.clear();
        self.match_rows.clear();
        self.match_cursor = 0;

        // Build phase: materialize ONLY `stored_right_vars` into `build_arena`
        self.save_left(&ctx.binding);
        let right_key_ids: Vec<usize> = self.right_keys.iter().map(|v| v.id).collect();
        let mut build_row_count: u32 = 0;

        self.right.begin(ctx)?;
        while self.right.next(ctx)? {
            ctx.check_interrupted()?;
            let slice = ctx.binding.as_slice();
            if Self::fill_key(
                slice,
                &right_key_ids,
                self.match_nulls,
                &mut self.probe_key_buf,
            ) {
                for &vid in &self.stored_right_vars {
                    self.build_arena.push(slice[vid].clone());
                }
                if let Some(bucket) = self.hash_table.get_mut(&self.probe_key_buf) {
                    bucket.push(build_row_count);
                } else {
                    self.hash_table
                        .insert(self.probe_key_buf.clone(), vec![build_row_count]);
                }
                build_row_count = build_row_count
                    .checked_add(1)
                    .expect("HashJoin build side exceeds u32::MAX rows");
            }
        }
        ctx.binding
            .as_mut_slice()
            .clone_from_slice(self.saved_left.as_slice());

        // Open probe side
        self.left.begin(ctx)
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            ctx.check_interrupted()?;

            // Emit remaining buffered matches for current left row (multi-match case only)
            if self.match_cursor < self.match_rows.len() {
                ctx.binding
                    .as_mut_slice()
                    .clone_from_slice(self.saved_left.as_slice());
                let row_idx = self.match_rows[self.match_cursor];
                self.match_cursor += 1;
                self.apply_right_row(&mut ctx.binding, row_idx);
                return Ok(true);
            }

            // Pull next probe row from `left`
            if !self.left.next(ctx)? {
                return Ok(false);
            }

            let has_key = Self::fill_key(
                ctx.binding.as_slice(),
                &self.left_key_ids,
                self.match_nulls,
                &mut self.probe_key_buf,
            );

            match self.kind {
                HashJoinKind::Semi => {
                    if has_key
                        && let Some(bucket) = self.hash_table.get(&self.probe_key_buf)
                        && bucket
                            .iter()
                            .any(|&r| self.keys_match(ctx.binding.as_slice(), r))
                    {
                        return Ok(true);
                    }
                }
                HashJoinKind::Anti => {
                    let matched = has_key
                        && self
                            .hash_table
                            .get(&self.probe_key_buf)
                            .is_some_and(|bucket| {
                                bucket
                                    .iter()
                                    .any(|&r| self.keys_match(ctx.binding.as_slice(), r))
                            });
                    if !matched {
                        return Ok(true);
                    }
                }
                HashJoinKind::Inner | HashJoinKind::LeftOuter => {
                    self.match_rows.clear();
                    self.match_cursor = 0;

                    if has_key && let Some(bucket) = self.hash_table.get(&self.probe_key_buf) {
                        let left_slice = ctx.binding.as_slice();
                        for &r in bucket {
                            if self.keys_match(left_slice, r) {
                                self.match_rows.push(r);
                            }
                        }
                    }

                    match self.match_rows.len() {
                        0 => {
                            if self.kind == HashJoinKind::LeftOuter {
                                self.null_right_vars(&mut ctx.binding);
                                return Ok(true);
                            }
                        }
                        1 => {
                            // Single-match fast path: write right outputs in-place with zero
                            // left-Binding clone.
                            let row_idx = self.match_rows[0];
                            self.match_rows.clear();
                            self.apply_right_row(&mut ctx.binding, row_idx);
                            return Ok(true);
                        }
                        _ => {
                            // Multi-match: save probe row once into reused buffer, emit first
                            // match immediately, and stream remaining matches on subsequent calls.
                            self.save_left(&ctx.binding);
                            let row_idx = self.match_rows[0];
                            self.match_cursor = 1;
                            self.apply_right_row(&mut ctx.binding, row_idx);
                            return Ok(true);
                        }
                    }
                }
            }
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.left.assign_nulls(ctx);
        self.null_right_vars(&mut ctx.binding);
    }

    fn explain(&self) -> PlanNode {
        let pairs: Vec<String> = self
            .left_keys
            .iter()
            .zip(&self.right_keys)
            .map(|(l, r)| format!("{} == {}", l, r))
            .collect();
        let name = match self.kind {
            HashJoinKind::Inner => "HashJoin",
            HashJoinKind::LeftOuter => "HashLeftOuterJoin",
            HashJoinKind::Semi => "HashSemiJoin",
            HashJoinKind::Anti => "HashAntiJoin",
        };
        PlanNode::new(name)
            .with_details(pairs.join(", "))
            .with_child(self.left.explain())
            .with_child(self.right.explain())
    }
}
