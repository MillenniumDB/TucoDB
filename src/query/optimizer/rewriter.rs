use std::collections::HashMap;

use crate::catalog::Value;
use crate::query::logical::expr::LogicalExpr;
use crate::query::logical::op::Op;
use crate::query::logical::pattern::{EdgePropertyRange, NodePropertyRange, PropertyBound};
use crate::query::params::Params;
use crate::query::var::{Var, VarType};

/// Applies semantics-preserving logical plan rewrites prior to physical planning:
/// 1. Fuses `Return { distinct: false, limit: Some(k), offset, op: OrderBy { .. } }` into `Op::TopK`.
/// 2. Extracts conjunctive `Numeric` (`Int`/`Double`), `DateTime` (`date`/`time`/`datetime`), and
///    `String` property range bounds from `WHERE` into `NodePropertyRange` / `EdgePropertyRange`
///    on the underlying `BasicGraphPattern` while retaining the residual filter.
pub fn rewrite_logical_plan(op: Op, params: &Params) -> Op {
    match op {
        Op::Where { op: child, expr } => {
            let mut cur = rewrite_logical_plan(*child, params);

            // Split top-level AND conjuncts to extract EXISTS / NOT EXISTS into SemiJoin / AntiJoin
            let mut conjuncts = Vec::new();
            flatten_and_owned(expr, &mut conjuncts);

            let mut remaining = Vec::new();
            let mut semi_anti: Vec<(bool, Op)> = Vec::new();

            for c in conjuncts {
                match c {
                    LogicalExpr::Exists(sub) => {
                        semi_anti.push((false, rewrite_logical_plan(*sub, params)));
                    }
                    LogicalExpr::Not(inner) => match *inner {
                        LogicalExpr::Exists(sub) => {
                            semi_anti.push((true, rewrite_logical_plan(*sub, params)));
                        }
                        other => remaining.push(LogicalExpr::Not(Box::new(other))),
                    },
                    other => remaining.push(other),
                }
            }

            if let Some(residual) = rebuild_and(remaining) {
                if let Op::BasicGraphPattern(mut bgp) = cur {
                    pushdown_property_ranges(&mut bgp, &residual, params);
                    pushdown_property_equalities(&mut bgp, &residual, params);
                    if let Some((hj_op, leftover)) =
                        try_split_into_hash_join(bgp.clone(), &residual)
                    {
                        cur = if let Some(rem) = leftover {
                            Op::Where {
                                op: Box::new(hj_op),
                                expr: rem,
                            }
                        } else {
                            hj_op
                        };
                    } else {
                        cur = Op::Where {
                            op: Box::new(Op::BasicGraphPattern(bgp)),
                            expr: residual,
                        };
                    }
                } else {
                    cur = Op::Where {
                        op: Box::new(cur),
                        expr: residual,
                    };
                }
            }

            for (is_anti, sub) in semi_anti {
                cur = if is_anti {
                    Op::AntiJoin {
                        left: Box::new(cur),
                        right: Box::new(sub),
                    }
                } else {
                    Op::SemiJoin {
                        left: Box::new(cur),
                        right: Box::new(sub),
                    }
                };
            }

            cur
        }
        Op::GraphScope {
            graph,
            alias,
            resolved_name,
            slot,
            op: child,
        } => Op::GraphScope {
            graph,
            alias,
            resolved_name,
            slot,
            op: Box::new(rewrite_logical_plan(*child, params)),
        },
        Op::CallSubquery {
            input,
            subquery,
            imported_vars,
            exported_vars,
            optional,
        } => Op::CallSubquery {
            input: Box::new(rewrite_logical_plan(*input, params)),
            subquery: Box::new(rewrite_logical_plan(*subquery, params)),
            imported_vars,
            exported_vars,
            optional,
        },
        Op::Having { op: child, expr } => Op::Having {
            op: Box::new(rewrite_logical_plan(*child, params)),
            expr,
        },
        Op::Let {
            op: child,
            bindings,
        } => Op::Let {
            op: Box::new(rewrite_logical_plan(*child, params)),
            bindings,
        },
        Op::Optional { left, right } => Op::Optional {
            left: Box::new(rewrite_logical_plan(*left, params)),
            right: Box::new(rewrite_logical_plan(*right, params)),
        },
        Op::SemiJoin { left, right } => Op::SemiJoin {
            left: Box::new(rewrite_logical_plan(*left, params)),
            right: Box::new(rewrite_logical_plan(*right, params)),
        },
        Op::AntiJoin { left, right } => Op::AntiJoin {
            left: Box::new(rewrite_logical_plan(*left, params)),
            right: Box::new(rewrite_logical_plan(*right, params)),
        },
        Op::HashJoin {
            left,
            right,
            left_keys,
            right_keys,
        } => Op::HashJoin {
            left: Box::new(rewrite_logical_plan(*left, params)),
            right: Box::new(rewrite_logical_plan(*right, params)),
            left_keys,
            right_keys,
        },
        Op::Union {
            branches,
            out_vars,
            headers,
            all,
            limit,
            offset,
        } => Op::Union {
            branches: branches
                .into_iter()
                .map(|(op, vars)| (rewrite_logical_plan(op, params), vars))
                .collect(),
            out_vars,
            headers,
            all,
            limit,
            offset,
        },
        Op::OrderBy {
            op: child,
            items,
            ascending,
        } => Op::OrderBy {
            op: Box::new(rewrite_logical_plan(*child, params)),
            items,
            ascending,
        },
        Op::GroupBy {
            op: child,
            group_items,
            aggregates,
        } => Op::GroupBy {
            op: Box::new(rewrite_logical_plan(*child, params)),
            group_items,
            aggregates,
        },
        Op::TopK {
            op: child,
            items,
            ascending,
            limit,
            offset,
            distinct_exprs,
        } => Op::TopK {
            op: Box::new(rewrite_logical_plan(*child, params)),
            items,
            ascending,
            limit,
            offset,
            distinct_exprs,
        },
        Op::Return {
            op: child,
            projection,
            distinct,
            limit,
            offset,
        } => {
            let child = rewrite_logical_plan(*child, params);
            if let Some(lim) = limit
                && let Op::OrderBy {
                    op: inner,
                    items,
                    ascending,
                } = child
            {
                let can_fuse_distinct = distinct
                    && !projection.is_empty()
                    && items
                        .iter()
                        .all(|item| projection.iter().any(|(pe, _)| pe == item));

                if !distinct || can_fuse_distinct {
                    let distinct_exprs = if can_fuse_distinct {
                        projection.iter().map(|(pe, _)| pe.clone()).collect()
                    } else {
                        Vec::new()
                    };
                    let top_k = Op::TopK {
                        op: inner,
                        items,
                        ascending,
                        limit: lim,
                        offset: offset.unwrap_or(0),
                        distinct_exprs,
                    };
                    Op::Return {
                        op: Box::new(top_k),
                        projection,
                        distinct: false,
                        limit: None,
                        offset: None,
                    }
                } else {
                    Op::Return {
                        op: Box::new(Op::OrderBy {
                            op: inner,
                            items,
                            ascending,
                        }),
                        projection,
                        distinct,
                        limit: Some(lim),
                        offset,
                    }
                }
            } else {
                Op::Return {
                    op: Box::new(child),
                    projection,
                    distinct,
                    limit,
                    offset,
                }
            }
        }
        Op::Sequence(ops) => Op::Sequence(
            ops.into_iter()
                .map(|o| rewrite_logical_plan(o, params))
                .collect(),
        ),
        Op::Explain { op: child, analyze } => Op::Explain {
            op: Box::new(rewrite_logical_plan(*child, params)),
            analyze,
        },
        Op::Describe {
            input,
            target,
            flags,
            out_vars,
            headers,
            limit,
            offset,
        } => Op::Describe {
            input: input.map(|child| Box::new(rewrite_logical_plan(*child, params))),
            target,
            flags,
            out_vars,
            headers,
            limit,
            offset,
        },
        other => other,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeFamily {
    Numeric,
    DateTime,
    String,
}

#[derive(Default)]
struct MergedBounds {
    family: Option<RangeFamily>,
    conflicted: bool,
    min: Option<PropertyBound>,
    max: Option<PropertyBound>,
}

impl MergedBounds {
    fn record_family(&mut self, family: RangeFamily) -> bool {
        if self.conflicted {
            return false;
        }
        match self.family {
            None => {
                self.family = Some(family);
                true
            }
            Some(existing) if existing == family => true,
            Some(_) => {
                self.conflicted = true;
                false
            }
        }
    }

    fn tighten_min(&mut self, family: RangeFamily, bound: PropertyBound) {
        if !self.record_family(family) {
            return;
        }
        let replace = match &self.min {
            None => true,
            Some(cur) => match bound.value.partial_cmp(&cur.value) {
                Some(std::cmp::Ordering::Greater) => true,
                Some(std::cmp::Ordering::Equal) => !bound.inclusive && cur.inclusive,
                _ => false,
            },
        };
        if replace {
            self.min = Some(bound);
        }
    }

    fn tighten_max(&mut self, family: RangeFamily, bound: PropertyBound) {
        if !self.record_family(family) {
            return;
        }
        let replace = match &self.max {
            None => true,
            Some(cur) => match bound.value.partial_cmp(&cur.value) {
                Some(std::cmp::Ordering::Less) => true,
                Some(std::cmp::Ordering::Equal) => !bound.inclusive && cur.inclusive,
                _ => false,
            },
        };
        if replace {
            self.max = Some(bound);
        }
    }
}

/// Node and edge variables appearing in `bgp`.
fn bgp_entity_vars(
    bgp: &crate::query::logical::pattern::OpBasicGraphPattern,
) -> std::collections::HashSet<Var> {
    let mut bgp_vars = std::collections::HashSet::new();
    for nl in &bgp.node_labels {
        if let Some(v) = nl.node.get_var() {
            bgp_vars.insert(v.clone());
        }
    }
    for e in &bgp.edges {
        if let Some(v) = e.from.get_var() {
            bgp_vars.insert(v.clone());
        }
        if let Some(v) = e.to.get_var() {
            bgp_vars.insert(v.clone());
        }
        if let Some(v) = e.edge.get_var() {
            bgp_vars.insert(v.clone());
        }
    }
    for np in &bgp.node_properties {
        if let Some(v) = np.node.get_var() {
            bgp_vars.insert(v.clone());
        }
    }
    for ep in &bgp.edge_properties {
        if let Some(v) = ep.edge.get_var() {
            bgp_vars.insert(v.clone());
        }
    }
    for p in &bgp.paths {
        if let Some(v) = p.from.get_var() {
            bgp_vars.insert(v.clone());
        }
        if let Some(v) = p.to.get_var() {
            bgp_vars.insert(v.clone());
        }
        if let Some(v) = &p.path_var {
            bgp_vars.insert(v.clone());
        }
    }
    for dv in &bgp.disjoint_vars {
        bgp_vars.insert(dv.clone());
    }
    bgp_vars
}

/// Copies `?x.k == C` conjuncts (`C` a literal or parameter) onto the BGP as property equality
/// patterns, so they are answered by the key/value index like `(?x {k: C})`. The residual
/// filter is kept. Equal values of other numeric types are found too (see `property_eq`).
fn pushdown_property_equalities(
    bgp: &mut crate::query::logical::pattern::OpBasicGraphPattern,
    expr: &LogicalExpr,
    params: &Params,
) {
    use crate::query::logical::pattern::VarOr;

    let bgp_vars = bgp_entity_vars(bgp);
    let mut conjuncts = Vec::new();
    flatten_and(expr, &mut conjuncts);
    for c in conjuncts {
        let LogicalExpr::Eq(l, r) = c else { continue };
        let (var, key, value) = match (l.as_ref(), r.as_ref()) {
            (LogicalExpr::Property { var, key }, other)
            | (other, LogicalExpr::Property { var, key }) => {
                let value = match other {
                    LogicalExpr::Literal(v) => v,
                    LogicalExpr::Param(name) => match params.get(name) {
                        Some(v) => v,
                        None => continue,
                    },
                    _ => continue,
                };
                (var, key, value)
            }
            _ => continue,
        };
        // Only types whose `==` the index answers exactly. (`null == null` is true, so NULL
        // must not require the property to exist.)
        let pushable = match value {
            Value::Double(d) => !d.is_nan(),
            Value::Int(_)
            | Value::Decimal(_)
            | Value::String(_)
            | Value::Bool(_)
            | Value::DateTime(_) => true,
            _ => false,
        };
        if !pushable || !bgp_vars.contains(var) {
            continue;
        }
        match var.var_type {
            VarType::Node => {
                let target = VarOr::Var(var.clone());
                if !bgp
                    .node_properties
                    .iter()
                    .any(|p| p.node == target && &p.key == key && &p.value == value)
                {
                    bgp.add_node_property(target, key.clone(), value.clone());
                }
            }
            VarType::Edge => {
                let target = VarOr::Var(var.clone());
                if !bgp
                    .edge_properties
                    .iter()
                    .any(|p| p.edge == target && &p.key == key && &p.value == value)
                {
                    bgp.add_edge_property(target, key.clone(), value.clone());
                }
            }
            _ => {}
        }
    }
}

fn pushdown_property_ranges(
    bgp: &mut crate::query::logical::pattern::OpBasicGraphPattern,
    expr: &LogicalExpr,
    params: &Params,
) {
    let bgp_vars = bgp_entity_vars(bgp);

    let mut conjuncts = Vec::new();
    flatten_and(expr, &mut conjuncts);

    // Track properties explicitly constrained to be non-null (`?x.k IS NOT NULL`), so
    // upper-bound-only predicates (`?x.k < C`) can safely push down without dropping Null rows.
    let mut not_null_props: std::collections::HashSet<(Var, String)> =
        std::collections::HashSet::new();
    for c in &conjuncts {
        if let Some(prop) = extract_is_not_null_prop(c) {
            not_null_props.insert(prop);
        }
    }

    let mut bounds_map: HashMap<(Var, String), MergedBounds> = HashMap::new();
    for c in conjuncts {
        if let Some((var, key, is_min, family, bound)) = extract_range_bound(c, params)
            && bgp_vars.contains(&var)
        {
            let entry = bounds_map.entry((var, key)).or_default();
            if is_min {
                entry.tighten_min(family, bound);
            } else {
                entry.tighten_max(family, bound);
            }
        }
    }

    let mut entries: Vec<((Var, String), MergedBounds)> = bounds_map.into_iter().collect();
    entries.sort_by(|a, b| (a.0.0.id, &a.0.1).cmp(&(b.0.0.id, &b.0.1)));

    for ((var, key), bounds) in entries {
        if bounds.conflicted || (bounds.min.is_none() && bounds.max.is_none()) {
            continue;
        }
        // In MQL's Value::partial_cmp, `Null < everything`. An upper-bound-only predicate
        // (`?x.k < C`) matches entities missing property `k` unless `?x.k IS NOT NULL` is also
        // present; avoid pushing down when Null would otherwise satisfy the filter.
        if bounds.min.is_none() && !not_null_props.contains(&(var.clone(), key.clone())) {
            continue;
        }
        match var.var_type {
            VarType::Node => {
                bgp.node_property_ranges
                    .push(NodePropertyRange::new(var, key, bounds.min, bounds.max));
            }
            VarType::Edge => {
                bgp.edge_property_ranges
                    .push(EdgePropertyRange::new(var, key, bounds.min, bounds.max));
            }
            _ => {}
        }
    }
}

fn flatten_and<'a>(expr: &'a LogicalExpr, out: &mut Vec<&'a LogicalExpr>) {
    match expr {
        LogicalExpr::And(l, r) => {
            flatten_and(l, out);
            flatten_and(r, out);
        }
        other => out.push(other),
    }
}

fn flatten_and_owned(expr: LogicalExpr, out: &mut Vec<LogicalExpr>) {
    match expr {
        LogicalExpr::And(l, r) => {
            flatten_and_owned(*l, out);
            flatten_and_owned(*r, out);
        }
        other => out.push(other),
    }
}

fn rebuild_and(mut exprs: Vec<LogicalExpr>) -> Option<LogicalExpr> {
    if exprs.is_empty() {
        return None;
    }
    let mut iter = exprs.drain(..);
    let mut acc = iter.next().unwrap();
    for e in iter {
        acc = LogicalExpr::And(Box::new(acc), Box::new(e));
    }
    Some(acc)
}

/// Splits a disconnected BGP (2 connected components) linked by a `WHERE` property/var
/// equi-join predicate (e.g. `MATCH (?a :Person), (?b :Person) WHERE ?a.city == ?b.city`)
/// into an `Op::HashJoin` to avoid a Cartesian product.
fn try_split_into_hash_join(
    bgp: crate::query::logical::pattern::OpBasicGraphPattern,
    residual: &LogicalExpr,
) -> Option<(Op, Option<LogicalExpr>)> {
    use crate::query::logical::pattern::OpBasicGraphPattern;
    use std::collections::HashSet;

    // Build variable adjacency across BGP clauses to find connected components
    let mut var_groups: Vec<HashSet<Var>> = Vec::new();
    let mut add_group = |vars: Vec<Var>| {
        if vars.is_empty() {
            return;
        }
        let mut merged: HashSet<Var> = vars.into_iter().collect();
        let mut i = 0;
        while i < var_groups.len() {
            if var_groups[i].iter().any(|v| merged.contains(v)) {
                let removed = var_groups.swap_remove(i);
                merged.extend(removed);
            } else {
                i += 1;
            }
        }
        var_groups.push(merged);
    };

    for nl in &bgp.node_labels {
        let mut vs = Vec::new();
        if let Some(v) = nl.node.get_var() {
            vs.push(v.clone());
        }
        if let Some(v) = nl.label.get_var() {
            vs.push(v.clone());
        }
        add_group(vs);
    }
    for e in &bgp.edges {
        let mut vs = Vec::new();
        for v in [
            e.from.get_var(),
            e.to.get_var(),
            e.label.get_var(),
            e.edge.get_var(),
        ]
        .into_iter()
        .flatten()
        {
            vs.push(v.clone());
        }
        add_group(vs);
    }
    for np in &bgp.node_properties {
        if let Some(v) = np.node.get_var() {
            add_group(vec![v.clone()]);
        }
    }
    for ep in &bgp.edge_properties {
        if let Some(v) = ep.edge.get_var() {
            add_group(vec![v.clone()]);
        }
    }
    for nr in &bgp.node_property_ranges {
        if let Some(v) = nr.node.get_var() {
            add_group(vec![v.clone()]);
        }
    }
    for er in &bgp.edge_property_ranges {
        if let Some(v) = er.edge.get_var() {
            add_group(vec![v.clone()]);
        }
    }
    for p in &bgp.paths {
        let mut vs = Vec::new();
        if let Some(v) = p.from.get_var() {
            vs.push(v.clone());
        }
        if let Some(v) = p.to.get_var() {
            vs.push(v.clone());
        }
        if let Some(v) = &p.path_var {
            vs.push(v.clone());
        }
        add_group(vs);
    }
    for dv in &bgp.disjoint_vars {
        add_group(vec![dv.clone()]);
    }

    // Only rewrite when there are exactly 2 disconnected components
    if var_groups.len() != 2 {
        return None;
    }

    let left_vars = &var_groups[0];
    let right_vars = &var_groups[1];

    // Inspect top-level AND conjuncts for an equality linking left_vars and right_vars
    let mut conjuncts = Vec::new();
    flatten_and_owned(residual.clone(), &mut conjuncts);

    let mut left_keys = Vec::new();
    let mut right_keys = Vec::new();
    let mut leftover = Vec::new();

    for c in conjuncts {
        if let LogicalExpr::Eq(ref l, ref r) = c {
            let l_vars = expr_referenced_vars(l);
            let r_vars = expr_referenced_vars(r);
            if !l_vars.is_empty() && !r_vars.is_empty() {
                if l_vars.iter().all(|v| left_vars.contains(v))
                    && r_vars.iter().all(|v| right_vars.contains(v))
                {
                    left_keys.push((**l).clone());
                    right_keys.push((**r).clone());
                    continue;
                }
                if r_vars.iter().all(|v| left_vars.contains(v))
                    && l_vars.iter().all(|v| right_vars.contains(v))
                {
                    left_keys.push((**r).clone());
                    right_keys.push((**l).clone());
                    continue;
                }
            }
        }
        leftover.push(c);
    }

    if left_keys.is_empty() {
        return None;
    }

    // Partition the BGP cleanly into left_bgp and right_bgp
    let mut left_bgp = OpBasicGraphPattern::new();
    let mut right_bgp = OpBasicGraphPattern::new();

    for nl in bgp.node_labels {
        let in_left = nl.node.get_var().is_some_and(|v| left_vars.contains(v))
            || nl.label.get_var().is_some_and(|v| left_vars.contains(v));
        if in_left {
            left_bgp.node_labels.push(nl);
        } else {
            right_bgp.node_labels.push(nl);
        }
    }
    for e in bgp.edges {
        let in_left = [
            e.from.get_var(),
            e.to.get_var(),
            e.label.get_var(),
            e.edge.get_var(),
        ]
        .into_iter()
        .flatten()
        .any(|v| left_vars.contains(v));
        if in_left {
            left_bgp.edges.push(e);
        } else {
            right_bgp.edges.push(e);
        }
    }
    for np in bgp.node_properties {
        if np.node.get_var().is_some_and(|v| left_vars.contains(v)) {
            left_bgp.node_properties.push(np);
        } else {
            right_bgp.node_properties.push(np);
        }
    }
    for ep in bgp.edge_properties {
        if ep.edge.get_var().is_some_and(|v| left_vars.contains(v)) {
            left_bgp.edge_properties.push(ep);
        } else {
            right_bgp.edge_properties.push(ep);
        }
    }
    for nr in bgp.node_property_ranges {
        if nr.node.get_var().is_some_and(|v| left_vars.contains(v)) {
            left_bgp.node_property_ranges.push(nr);
        } else {
            right_bgp.node_property_ranges.push(nr);
        }
    }
    for er in bgp.edge_property_ranges {
        if er.edge.get_var().is_some_and(|v| left_vars.contains(v)) {
            left_bgp.edge_property_ranges.push(er);
        } else {
            right_bgp.edge_property_ranges.push(er);
        }
    }
    for p in bgp.paths {
        let in_left = [p.from.get_var(), p.to.get_var(), p.path_var.as_ref()]
            .into_iter()
            .flatten()
            .any(|v| left_vars.contains(v));
        if in_left {
            left_bgp.paths.push(p);
        } else {
            right_bgp.paths.push(p);
        }
    }
    for dv in bgp.disjoint_vars {
        if left_vars.contains(&dv) {
            left_bgp.disjoint_vars.push(dv);
        } else {
            right_bgp.disjoint_vars.push(dv);
        }
    }

    let hj = Op::HashJoin {
        left: Box::new(Op::BasicGraphPattern(left_bgp)),
        right: Box::new(Op::BasicGraphPattern(right_bgp)),
        left_keys,
        right_keys,
    };
    Some((hj, rebuild_and(leftover)))
}

fn expr_referenced_vars(expr: &LogicalExpr) -> Vec<Var> {
    let mut out = Vec::new();
    fn rec(e: &LogicalExpr, out: &mut Vec<Var>) {
        match e {
            LogicalExpr::Var(v) | LogicalExpr::Property { var: v, .. } => {
                if !out.contains(v) {
                    out.push(v.clone());
                }
            }
            LogicalExpr::Literal(_) | LogicalExpr::Param(_) | LogicalExpr::Exists(_) => {}
            LogicalExpr::Qualified { target, .. }
            | LogicalExpr::QualifiedProperty { target, .. } => rec(target, out),
            LogicalExpr::Labels(inner)
            | LogicalExpr::Properties(inner)
            | LogicalExpr::Len(inner)
            | LogicalExpr::Not(inner) => rec(inner, out),
            LogicalExpr::Str {
                expr,
                include_edges,
            } => {
                rec(expr, out);
                if let Some(inc) = include_edges {
                    rec(inc, out);
                }
            }
            LogicalExpr::Aggregate { expr, .. } => {
                if let Some(inner) = expr {
                    rec(inner, out);
                }
            }
            LogicalExpr::Add(l, r)
            | LogicalExpr::Sub(l, r)
            | LogicalExpr::Mul(l, r)
            | LogicalExpr::Div(l, r)
            | LogicalExpr::Mod(l, r)
            | LogicalExpr::Eq(l, r)
            | LogicalExpr::Neq(l, r)
            | LogicalExpr::Lt(l, r)
            | LogicalExpr::Lte(l, r)
            | LogicalExpr::Gt(l, r)
            | LogicalExpr::Gte(l, r)
            | LogicalExpr::And(l, r)
            | LogicalExpr::Or(l, r)
            | LogicalExpr::TensorDistance { lhs: l, rhs: r, .. } => {
                rec(l, out);
                rec(r, out);
            }
            LogicalExpr::EditDistance { lhs, rhs, metric } => {
                rec(lhs, out);
                rec(rhs, out);
                if let Some(m) = metric {
                    rec(m, out);
                }
            }
            LogicalExpr::Normalize { expr, form } => {
                rec(expr, out);
                if let Some(f) = form {
                    rec(f, out);
                }
            }
            LogicalExpr::Regex {
                text,
                pattern,
                flags,
            } => {
                rec(text, out);
                rec(pattern, out);
                if let Some(fl) = flags {
                    rec(fl, out);
                }
            }
            LogicalExpr::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } => {
                rec(object, out);
                rec(index_name, out);
                rec(query, out);
                if let Some(k) = k1 {
                    rec(k, out);
                }
                if let Some(b) = b {
                    rec(b, out);
                }
            }
            LogicalExpr::List(items) | LogicalExpr::Coalesce(items) => {
                for item in items {
                    rec(item, out);
                }
            }
            LogicalExpr::Dict(entries) => {
                for (_, v) in entries {
                    rec(v, out);
                }
            }
        }
    }
    rec(expr, &mut out);
    out
}

fn extract_is_not_null_prop(expr: &LogicalExpr) -> Option<(Var, String)> {
    match expr {
        LogicalExpr::Neq(l, r) => match (l.as_ref(), r.as_ref()) {
            (LogicalExpr::Property { var, key }, LogicalExpr::Literal(Value::Null))
            | (LogicalExpr::Literal(Value::Null), LogicalExpr::Property { var, key }) => {
                Some((var.clone(), key.clone()))
            }
            _ => None,
        },
        _ => None,
    }
}

fn resolve_range_const(expr: &LogicalExpr, params: &Params) -> Option<(RangeFamily, Value)> {
    let val = match expr {
        LogicalExpr::Literal(v) => v,
        LogicalExpr::Param(name) => params.get(name)?,
        _ => return None,
    };
    match val {
        Value::Int(_) | Value::Decimal(_) => Some((RangeFamily::Numeric, val.clone())),
        Value::Double(d) if !d.is_nan() => Some((RangeFamily::Numeric, val.clone())),
        Value::DateTime(_) => Some((RangeFamily::DateTime, val.clone())),
        Value::String(_) => Some((RangeFamily::String, val.clone())),
        _ => None,
    }
}

/// Extracts `(var, key, is_min_bound, RangeFamily, PropertyBound)` from a comparison conjunct.
fn extract_range_bound(
    expr: &LogicalExpr,
    params: &Params,
) -> Option<(Var, String, bool, RangeFamily, PropertyBound)> {
    match expr {
        LogicalExpr::Gt(l, r) => {
            if let LogicalExpr::Property { var, key } = l.as_ref()
                && let Some((fam, v)) = resolve_range_const(r, params)
            {
                return Some((
                    var.clone(),
                    key.clone(),
                    true,
                    fam,
                    PropertyBound::exclusive(v),
                ));
            }
            if let LogicalExpr::Property { var, key } = r.as_ref()
                && let Some((fam, v)) = resolve_range_const(l, params)
            {
                return Some((
                    var.clone(),
                    key.clone(),
                    false,
                    fam,
                    PropertyBound::exclusive(v),
                ));
            }
            None
        }
        LogicalExpr::Gte(l, r) => {
            if let LogicalExpr::Property { var, key } = l.as_ref()
                && let Some((fam, v)) = resolve_range_const(r, params)
            {
                return Some((
                    var.clone(),
                    key.clone(),
                    true,
                    fam,
                    PropertyBound::inclusive(v),
                ));
            }
            if let LogicalExpr::Property { var, key } = r.as_ref()
                && let Some((fam, v)) = resolve_range_const(l, params)
            {
                return Some((
                    var.clone(),
                    key.clone(),
                    false,
                    fam,
                    PropertyBound::inclusive(v),
                ));
            }
            None
        }
        LogicalExpr::Lt(l, r) => {
            if let LogicalExpr::Property { var, key } = l.as_ref()
                && let Some((fam, v)) = resolve_range_const(r, params)
            {
                return Some((
                    var.clone(),
                    key.clone(),
                    false,
                    fam,
                    PropertyBound::exclusive(v),
                ));
            }
            if let LogicalExpr::Property { var, key } = r.as_ref()
                && let Some((fam, v)) = resolve_range_const(l, params)
            {
                return Some((
                    var.clone(),
                    key.clone(),
                    true,
                    fam,
                    PropertyBound::exclusive(v),
                ));
            }
            None
        }
        LogicalExpr::Lte(l, r) => {
            if let LogicalExpr::Property { var, key } = l.as_ref()
                && let Some((fam, v)) = resolve_range_const(r, params)
            {
                return Some((
                    var.clone(),
                    key.clone(),
                    false,
                    fam,
                    PropertyBound::inclusive(v),
                ));
            }
            if let LogicalExpr::Property { var, key } = r.as_ref()
                && let Some((fam, v)) = resolve_range_const(l, params)
            {
                return Some((
                    var.clone(),
                    key.clone(),
                    true,
                    fam,
                    PropertyBound::inclusive(v),
                ));
            }
            None
        }
        _ => None,
    }
}
