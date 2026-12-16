use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::catalog::{Decimal, Value};
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding::Binding;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::expr::BindingExpr;
use crate::query::logical::expr::AggregateKind;
use crate::query::var::Var;

/// Numeric sum state supporting `Int`, `Decimal`, and `Double`, with the same promotion rules as
/// `+`: Int and Decimal mix exactly as Decimal; any Double, or an overflow, gives Float.
#[derive(Debug, Default)]
enum NumSum {
    #[default]
    Empty,
    Int(i64),
    Decimal(Decimal),
    Float(f64),
}

impl NumSum {
    fn add_int(&mut self, i: i64) {
        *self = match *self {
            Self::Empty => Self::Int(i),
            Self::Int(s) => match s.checked_add(i) {
                Some(sum) => Self::Int(sum),
                None => Self::Float((s as f64) + (i as f64)),
            },
            Self::Decimal(d) => Self::add_exact(d, Decimal::int_units_i128(i), i as f64),
            Self::Float(f) => Self::Float(f + (i as f64)),
        };
    }

    fn add_decimal(&mut self, d: Decimal) {
        *self = match *self {
            Self::Empty => Self::Decimal(d),
            Self::Decimal(s) => Self::add_exact(s, d.units_i128(), d.to_f64()),
            Self::Int(i) => Self::add_exact(d, Decimal::int_units_i128(i), i as f64),
            Self::Float(f) => Self::Float(f + d.to_f64()),
        };
    }

    /// `d + units`, falling back to Float when the exact sum does not fit.
    fn add_exact(d: Decimal, units: i128, as_f64: f64) -> Self {
        match Decimal::from_units_i128(d.units_i128() + units) {
            Some(sum) => Self::Decimal(sum),
            None => Self::Float(d.to_f64() + as_f64),
        }
    }

    fn add_float(&mut self, x: f64) {
        *self = match *self {
            Self::Empty => Self::Float(x),
            Self::Int(i) => Self::Float((i as f64) + x),
            Self::Decimal(d) => Self::Float(d.to_f64() + x),
            Self::Float(f) => Self::Float(f + x),
        };
    }

    fn finalize(self) -> Value {
        match self {
            Self::Empty => Value::Null,
            Self::Int(i) => Value::Int(i),
            Self::Decimal(d) => Value::Decimal(d),
            Self::Float(f) => Value::Double(f),
        }
    }
}

/// Runtime accumulator for a single aggregate call inside a `HashGroupBy` bucket.
#[derive(Debug)]
struct Accumulator {
    kind: AggregateKind,
    distinct_seen: Option<HashSet<Value>>,
    count: u64,
    sum: NumSum,
    avg_sum: f64,
    best: Option<Value>,
    collected: Vec<Value>,
}

impl Accumulator {
    fn new(kind: AggregateKind, distinct: bool) -> Self {
        Self {
            kind,
            distinct_seen: if distinct { Some(HashSet::new()) } else { None },
            count: 0,
            sum: NumSum::Empty,
            avg_sum: 0.0,
            best: None,
            collected: Vec::new(),
        }
    }

    fn feed_star(&mut self) {
        self.count += 1;
    }

    fn feed_star_distinct(&mut self, row_key: Vec<Value>) {
        if let Some(seen) = &mut self.distinct_seen
            && !seen.insert(Value::List(row_key))
        {
            return;
        }
        self.count += 1;
    }

    fn feed(&mut self, val: Value) {
        if val.is_null() {
            return;
        }
        if matches!(
            self.kind,
            AggregateKind::Sum | AggregateKind::Avg | AggregateKind::Min | AggregateKind::Max
        ) && matches!(val, Value::Double(d) if d.is_nan())
        {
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
                Value::Int(i) => self.sum.add_int(i),
                Value::Decimal(d) => self.sum.add_decimal(d),
                Value::Double(d) => self.sum.add_float(d),
                _ => {}
            },
            AggregateKind::Avg => match val {
                Value::Int(i) => {
                    self.avg_sum += i as f64;
                    self.count += 1;
                }
                Value::Decimal(d) => {
                    self.avg_sum += d.to_f64();
                    self.count += 1;
                }
                Value::Double(d) => {
                    self.avg_sum += d;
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
            AggregateKind::Sum => self.sum.finalize(),
            AggregateKind::Avg => {
                if self.count == 0 {
                    Value::Null
                } else {
                    Value::Double(self.avg_sum / self.count as f64)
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
    /// Named variables in scope used to deduplicate rows for `COUNT(DISTINCT *)`.
    pub star_vars: Vec<Var>,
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

        if self.group_exprs.is_empty() {
            // Fast path for global aggregation (no GROUP BY): avoid hashing an empty Vec<Value>
            // on every single input row.
            let mut accs: Vec<Accumulator> = self
                .aggregates
                .iter()
                .map(|a| Accumulator::new(a.kind, a.distinct))
                .collect();

            while self.child.next(ctx)? {
                ctx.check_interrupted()?;
                for (agg, acc) in self.aggregates.iter().zip(accs.iter_mut()) {
                    match &agg.expr {
                        None if agg.distinct => {
                            let row_key: Vec<Value> = agg
                                .star_vars
                                .iter()
                                .map(|v| ctx.binding.get(v).clone())
                                .collect();
                            acc.feed_star_distinct(row_key);
                        }
                        None => acc.feed_star(),
                        Some(expr) => {
                            if agg.kind == AggregateKind::Count && !agg.distinct {
                                if !expr.eval(ctx)?.is_null() {
                                    acc.feed_star();
                                }
                            } else {
                                let val = expr.eval(ctx)?.into_owned();
                                acc.feed(val);
                            }
                        }
                    }
                }
            }

            group_order.push(Vec::new());
            group_accs.push(accs);
        } else {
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
                        None if agg.distinct => {
                            let row_key: Vec<Value> = agg
                                .star_vars
                                .iter()
                                .map(|v| ctx.binding.get(v).clone())
                                .collect();
                            acc.feed_star_distinct(row_key);
                        }
                        None => acc.feed_star(),
                        Some(expr) => {
                            if agg.kind == AggregateKind::Count && !agg.distinct {
                                if !expr.eval(ctx)?.is_null() {
                                    acc.feed_star();
                                }
                            } else {
                                let val = expr.eval(ctx)?.into_owned();
                                acc.feed(val);
                            }
                        }
                    }
                }
            }
        }

        let var_count = ctx.binding.len();
        for (key_vals, accs) in group_order.into_iter().zip(group_accs) {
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
                    None => format!("{}({}*) -> {}", a.kind, d, a.target_var),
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
