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
/// such as `?a.city == ?b.city`), skipping `Value::Null` keys per standard join semantics.
#[derive(Debug)]
pub struct HashJoin {
    left: Box<dyn BindingIter>,
    right: Box<dyn BindingIter>,
    left_keys: Vec<Var>,
    right_keys: Vec<Var>,
    right_out_vars: Vec<Var>,
    kind: HashJoinKind,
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
            hash_table: HashMap::new(),
            current_left: None,
            current_matches: Vec::new(),
            match_cursor: 0,
        }
    }

    /// Canonicalizes integer/double numeric join keys so `Int(10)` and `Double(10.0)` hash identically.
    fn extract_key(binding: &Binding, keys: &[Var]) -> Option<Vec<Value>> {
        let mut tuple = Vec::with_capacity(keys.len());
        for k in keys {
            let v = binding.get(k);
            if v.is_null() {
                return None;
            }
            let canon = match v {
                Value::Double(d)
                    if d.is_finite()
                        && d.fract() == 0.0
                        && *d >= i64::MIN as f64
                        && *d <= i64::MAX as f64 =>
                {
                    Value::Int(*d as i64)
                }
                other => other.clone(),
            };
            tuple.push(canon);
        }
        Some(tuple)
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
            if let Some(key) = Self::extract_key(&ctx.binding, &self.right_keys) {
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
            let probe_key = Self::extract_key(&left_binding, &self.left_keys);
            let hits = probe_key.as_ref().and_then(|k| self.hash_table.get(k));

            match self.kind {
                HashJoinKind::Inner => {
                    if let Some(matches) = hits
                        && !matches.is_empty()
                    {
                        self.current_left = Some(left_binding);
                        self.current_matches = matches.clone();
                        self.match_cursor = 0;
                    }
                }
                HashJoinKind::LeftOuter => {
                    if let Some(matches) = hits
                        && !matches.is_empty()
                    {
                        self.current_left = Some(left_binding);
                        self.current_matches = matches.clone();
                        self.match_cursor = 0;
                    } else {
                        ctx.binding = left_binding;
                        self.null_right_vars(&mut ctx.binding);
                        return Ok(true);
                    }
                }
                HashJoinKind::Semi => {
                    if hits.is_some_and(|m| !m.is_empty()) {
                        ctx.binding = left_binding;
                        return Ok(true);
                    }
                }
                HashJoinKind::Anti => {
                    if !hits.is_some_and(|m| !m.is_empty()) {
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
