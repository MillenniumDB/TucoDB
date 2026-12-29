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
/// (see `HashJoin::extract_key`) and each candidate in a bucket is confirmed with `==`.
#[derive(Debug)]
pub struct HashJoin {
    left: Box<dyn BindingIter>,
    right: Box<dyn BindingIter>,
    left_keys: Vec<Var>,
    right_keys: Vec<Var>,
    right_out_vars: Vec<Var>,
    kind: HashJoinKind,
    /// When `true` (default, matching MQL `==`), `Null` is an ordinary join key so
    /// `null == null` matches. When `false` (pattern-variable `OPTIONAL` / `Semi` / `Anti`
    /// joins), a `Null` key never matches anything.
    match_nulls: bool,
    hash_table: HashMap<Vec<Value>, Vec<Binding>>,
    current_left: Option<Binding>,
    current_matches: Vec<Binding>,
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
        Self {
            left,
            right,
            left_keys,
            right_keys,
            right_out_vars,
            kind,
            match_nulls: true,
            hash_table: HashMap::new(),
            current_left: None,
            current_matches: Vec::new(),
            match_cursor: 0,
        }
    }

    pub fn with_match_nulls(mut self, match_nulls: bool) -> Self {
        self.match_nulls = match_nulls;
        self
    }

    /// The hash key of a row: values equal under `==` always get equal hash keys, but equal
    /// hash keys only mean "candidate" (see [`HashJoin::keys_match`]). Every number becomes
    /// its nearest `f64`: `==` on numbers is exact or goes through `Decimal::to_f64`, so equal
    /// numbers share it, even where `==` is not transitive (a Double equal to two different
    /// large Decimals). Null is an ordinary key when `match_nulls` is true (`null == null`),
    /// and excluded otherwise; a row with a NaN key matches nothing (`NaN == NaN` is false).
    fn extract_key(&self, binding: &Binding, keys: &[Var]) -> Option<Vec<Value>> {
        let mut tuple = Vec::with_capacity(keys.len());
        for k in keys {
            tuple.push(match binding.get(k) {
                Value::Null if !self.match_nulls => return None,
                Value::Double(d) if d.is_nan() => return None,
                Value::Double(d) => Value::Double(*d),
                Value::Int(i) => Value::Double(*i as f64),
                Value::Decimal(d) => Value::Double(d.to_f64()),
                v => v.clone(),
            });
        }
        Some(tuple)
    }

    /// Whether a probe row and a same-bucket build row really join: every key pair is `==`.
    fn keys_match(&self, left: &Binding, right: &Binding) -> bool {
        self.left_keys
            .iter()
            .zip(&self.right_keys)
            .all(|(l, r)| left.get(l).query_eq(right.get(r)))
    }

    fn apply_right_vars(&self, dst: &mut Binding, src: &Binding) {
        for v in &self.right_out_vars {
            dst.set(v, src.get(v).clone());
        }
    }

    fn null_right_vars(&self, dst: &mut Binding) {
        for v in &self.right_out_vars {
            dst.set(v, Value::Null);
        }
    }
}

impl BindingIter for HashJoin {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.hash_table.clear();
        self.current_left = None;
        self.current_matches.clear();
        self.match_cursor = 0;

        // Build phase: materialize `right` into hash table
        let saved = ctx.binding.clone();
        self.right.begin(ctx)?;
        while self.right.next(ctx)? {
            ctx.check_interrupted()?;
            if let Some(key) = self.extract_key(&ctx.binding, &self.right_keys) {
                self.hash_table
                    .entry(key)
                    .or_default()
                    .push(ctx.binding.clone());
            }
        }
        ctx.binding = saved;

        // Open probe side
        self.left.begin(ctx)
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            ctx.check_interrupted()?;

            // Emit remaining buffered matches for current left row
            if self.match_cursor < self.current_matches.len() {
                if let Some(left_b) = &self.current_left {
                    ctx.binding = left_b.clone();
                }
                let right_b = &self.current_matches[self.match_cursor];
                self.match_cursor += 1;
                self.apply_right_vars(&mut ctx.binding, right_b);
                return Ok(true);
            }

            // Pull next probe row from `left`
            if !self.left.next(ctx)? {
                return Ok(false);
            }

            let left_binding = ctx.binding.clone();
            let probe_key = self.extract_key(&left_binding, &self.left_keys);
            let bucket = probe_key
                .as_ref()
                .and_then(|k| self.hash_table.get(k))
                .map_or(&[][..], Vec::as_slice);

            match self.kind {
                HashJoinKind::Inner | HashJoinKind::LeftOuter => {
                    let matches: Vec<Binding> = bucket
                        .iter()
                        .filter(|r| self.keys_match(&left_binding, r))
                        .cloned()
                        .collect();
                    if !matches.is_empty() {
                        self.current_left = Some(left_binding);
                        self.current_matches = matches;
                        self.match_cursor = 0;
                    } else if self.kind == HashJoinKind::LeftOuter {
                        ctx.binding = left_binding;
                        self.null_right_vars(&mut ctx.binding);
                        return Ok(true);
                    }
                }
                HashJoinKind::Semi => {
                    if bucket.iter().any(|r| self.keys_match(&left_binding, r)) {
                        ctx.binding = left_binding;
                        return Ok(true);
                    }
                }
                HashJoinKind::Anti => {
                    if !bucket.iter().any(|r| self.keys_match(&left_binding, r)) {
                        ctx.binding = left_binding;
                        return Ok(true);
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
