use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding::Binding;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::expr::BindingExpr;
use crate::query::logical::expr::AggregateKind;
use crate::query::var::Var;

/// Runtime accumulator for a single aggregate call inside a `HashGroupBy` bucket.
#[derive(Debug)]
struct Accumulator {
    kind: AggregateKind,
    distinct_seen: Option<HashSet<Value>>,
    count: u64,
    sum_int: i64,
    sum_float: f64,
    has_float: bool,
    has_numeric: bool,
    best: Option<Value>,
    collected: Vec<Value>,
}

impl Accumulator {
    fn new(kind: AggregateKind, distinct: bool) -> Self {
        Self {
            kind,
            distinct_seen: if distinct { Some(HashSet::new()) } else { None },
            count: 0,
            sum_int: 0,
            sum_float: 0.0,
            has_float: false,
            has_numeric: false,
            best: None,
            collected: Vec::new(),
        }
    }

    fn feed_star(&mut self) {
        self.count += 1;
    }

    fn feed(&mut self, val: Value) {
        if val.is_null() {
            return;
        }
        if let Some(seen) = &mut self.distinct_seen
            && !seen.insert(val.clone())
        {
            return;
        }

        match self.kind {
            AggregateKind::Count => {
                self.count += 1;
            }
            AggregateKind::Sum => match val {
                Value::Int(i) => {
                    self.has_numeric = true;
                    if self.has_float {
                        self.sum_float += i as f64;
                    } else if let Some(s) = self.sum_int.checked_add(i) {
                        self.sum_int = s;
                    } else {
                        self.has_float = true;
                        self.sum_float = (self.sum_int as f64) + (i as f64);
                    }
                }
                Value::Double(d) if !d.is_nan() => {
                    self.has_numeric = true;
                    if !self.has_float {
                        self.has_float = true;
                        self.sum_float = self.sum_int as f64;
                    }
                    self.sum_float += d;
                }
                _ => {}
            },
            AggregateKind::Avg => match val {
                Value::Int(i) => {
                    self.sum_float += i as f64;
                    self.count += 1;
                }
                Value::Double(d) if !d.is_nan() => {
                    self.sum_float += d;
                    self.count += 1;
                }
                _ => {}
            },
            AggregateKind::Min => match &self.best {
                None => self.best = Some(val),
                Some(cur) => {
                    if val.partial_cmp(cur) == Some(Ordering::Less) {
                        self.best = Some(val);
                    }
                }
            },
            AggregateKind::Max => match &self.best {
                None => self.best = Some(val),
                Some(cur) => {
                    if val.partial_cmp(cur) == Some(Ordering::Greater) {
                        self.best = Some(val);
                    }
                }
            },
            AggregateKind::Collect => {
                self.collected.push(val);
            }
        }
    }

    fn finalize(self) -> Value {
        match self.kind {
            AggregateKind::Count => Value::Int(self.count as i64),
            AggregateKind::Sum => {
                if !self.has_numeric {
                    Value::Null
                } else if self.has_float {
                    Value::Double(self.sum_float)
                } else {
                    Value::Int(self.sum_int)
                }
            }
            AggregateKind::Avg => {
                if self.count == 0 {
                    Value::Null
                } else {
                    Value::Double(self.sum_float / self.count as f64)
                }
            }
            AggregateKind::Min | AggregateKind::Max => self.best.unwrap_or(Value::Null),
            AggregateKind::Collect => Value::List(self.collected),
        }
    }
}

/// Specification for one lowered aggregate inside [`HashGroupBy`].
#[derive(Debug)]
pub struct PhysicalAggregate {
    pub kind: AggregateKind,
    pub expr: Option<Box<dyn BindingExpr>>,
    pub distinct: bool,
    pub target_var: Var,
}

/// Hash-based `GROUP BY` and global aggregation operator (`COUNT`, `SUM`, `AVG`, `MIN`, `MAX`, `COLLECT`).
#[derive(Debug)]
pub struct HashGroupBy {
    child: Box<dyn BindingIter>,
    group_exprs: Vec<(Box<dyn BindingExpr>, Var)>,
    aggregates: Vec<PhysicalAggregate>,
    materialized: Vec<Binding>,
    cursor: usize,
}

impl HashGroupBy {
    pub fn new(
        child: Box<dyn BindingIter>,
        group_exprs: Vec<(Box<dyn BindingExpr>, Var)>,
        aggregates: Vec<PhysicalAggregate>,
    ) -> Self {
        Self {
            child,
            group_exprs,
            aggregates,
            materialized: Vec::new(),
            cursor: 0,
        }
    }
}

impl BindingIter for HashGroupBy {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.begin(ctx)?;
        self.materialized.clear();
        self.cursor = 0;

        let mut group_order: Vec<Vec<Value>> = Vec::new();
        let mut group_map: HashMap<Vec<Value>, usize> = HashMap::new();
        let mut group_accs: Vec<Vec<Accumulator>> = Vec::new();

        while self.child.next(ctx)? {
            ctx.check_interrupted()?;

            let mut key = Vec::with_capacity(self.group_exprs.len());
            for (expr, _) in &self.group_exprs {
                key.push(expr.eval(ctx)?.into_owned());
            }

            let bucket_idx = if let Some(&idx) = group_map.get(&key) {
                idx
            } else {
                let idx = group_accs.len();
                group_map.insert(key.clone(), idx);
                group_order.push(key);
                let accs = self
                    .aggregates
                    .iter()
                    .map(|a| Accumulator::new(a.kind, a.distinct))
                    .collect();
                group_accs.push(accs);
                idx
            };

            let accs = &mut group_accs[bucket_idx];
            for (agg, acc) in self.aggregates.iter().zip(accs.iter_mut()) {
                match &agg.expr {
                    None => acc.feed_star(),
                    Some(expr) => {
                        let val = expr.eval(ctx)?.into_owned();
                        acc.feed(val);
                    }
                }
            }
        }

        // Implicit global aggregation over 0 input rows emits 1 row with empty accumulators
        if self.group_exprs.is_empty() && group_accs.is_empty() {
            group_order.push(Vec::new());
            group_accs.push(
                self.aggregates
                    .iter()
                    .map(|a| Accumulator::new(a.kind, a.distinct))
                    .collect(),
            );
        }

        let var_count = ctx.binding.len();
        for (key_vals, accs) in group_order.into_iter().zip(group_accs.into_iter()) {
            let mut b = Binding::new(var_count);
            for ((_, gvar), val) in self.group_exprs.iter().zip(key_vals) {
                b.set(gvar, val);
            }
            for (agg, acc) in self.aggregates.iter().zip(accs) {
                b.set(&agg.target_var, acc.finalize());
            }
            self.materialized.push(b);
        }

        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.cursor < self.materialized.len() {
            ctx.binding = self.materialized[self.cursor].clone();
            self.cursor += 1;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        for (_, gvar) in &self.group_exprs {
            ctx.binding.set(gvar, Value::Null);
        }
        for agg in &self.aggregates {
            ctx.binding.set(&agg.target_var, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let g_desc: Vec<String> = self
            .group_exprs
            .iter()
            .map(|(e, v)| format!("{} -> {}", e, v))
            .collect();
        let a_desc: Vec<String> = self
            .aggregates
            .iter()
            .map(|a| {
                let d = if a.distinct { "DISTINCT " } else { "" };
                match &a.expr {
                    None => format!("{}(*) -> {}", a.kind, a.target_var),
                    Some(e) => format!("{}({}{}) -> {}", a.kind, d, e, a.target_var),
                }
            })
            .collect();
        PlanNode::new("HashGroupBy")
            .with_details(format!(
                "groups=[{}], aggs=[{}]",
                g_desc.join(", "),
                a_desc.join(", ")
            ))
            .with_child(self.child.explain())
    }
}
