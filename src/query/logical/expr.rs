use std::collections::HashSet;
use std::fmt;

use crate::catalog::{DistanceMetric, Value};
use crate::query::logical::graph::GraphRef;
use crate::query::logical::op::Op;
use crate::query::var::{Var, VarManager};

/// Derived expression referenced in a query clause (e.g. `WHERE`, `ORDER BY`)
/// that should be projected by `RETURN *`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DerivedExpr {
    Property {
        var: Var,
        key: String,
    },
    Labels(Var),
    Properties(Var),
    QualifiedProperty {
        var: Var,
        graph: GraphRef,
        key: String,
    },
    QualifiedLabels {
        var: Var,
        graph: GraphRef,
    },
    QualifiedProperties {
        var: Var,
        graph: GraphRef,
    },
}

/// Supported MQL aggregate functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AggregateKind {
    Count,
    Sum,
    Avg,
    Min,
    Max,
    Collect,
}

impl fmt::Display for AggregateKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Count => write!(f, "COUNT"),
            Self::Sum => write!(f, "SUM"),
            Self::Avg => write!(f, "AVG"),
            Self::Min => write!(f, "MIN"),
            Self::Max => write!(f, "MAX"),
            Self::Collect => write!(f, "COLLECT"),
        }
    }
}

/// Logical query expression before optimization and physical lowering.
#[derive(Debug, Clone, PartialEq)]
pub enum LogicalExpr {
    Var(Var),
    Param(String),
    Property {
        var: Var,
        key: String,
    },
    /// Graph-qualified entity reference (`?p@social`, `Ada@social`, `_e0@finance`).
    Qualified {
        target: Box<LogicalExpr>,
        graph: GraphRef,
    },
    /// Graph-qualified property access (`?p@social.name`, `Ada@social.name`).
    QualifiedProperty {
        target: Box<LogicalExpr>,
        graph: GraphRef,
        key: String,
    },
    Labels(Box<LogicalExpr>),
    Properties(Box<LogicalExpr>),
    Str {
        expr: Box<LogicalExpr>,
        include_edges: Option<Box<LogicalExpr>>,
    },
    Len(Box<LogicalExpr>),
    Normalize {
        expr: Box<LogicalExpr>,
        form: Option<Box<LogicalExpr>>,
    },
    TensorDistance {
        metric: DistanceMetric,
        lhs: Box<LogicalExpr>,
        rhs: Box<LogicalExpr>,
    },
    Bm25Score {
        object: Box<LogicalExpr>,
        index_name: Box<LogicalExpr>,
        query: Box<LogicalExpr>,
        k1: Option<Box<LogicalExpr>>,
        b: Option<Box<LogicalExpr>>,
    },
    Regex {
        text: Box<LogicalExpr>,
        pattern: Box<LogicalExpr>,
        flags: Option<Box<LogicalExpr>>,
    },
    EditDistance {
        lhs: Box<LogicalExpr>,
        rhs: Box<LogicalExpr>,
        metric: Option<Box<LogicalExpr>>,
    },
    Aggregate {
        kind: AggregateKind,
        expr: Option<Box<LogicalExpr>>,
        distinct: bool,
    },
    Literal(Value),
    List(Vec<LogicalExpr>),
    Dict(Vec<(String, LogicalExpr)>),
    Coalesce(Vec<LogicalExpr>),
    // Arithmetic
    Add(Box<LogicalExpr>, Box<LogicalExpr>),
    Sub(Box<LogicalExpr>, Box<LogicalExpr>),
    Mul(Box<LogicalExpr>, Box<LogicalExpr>),
    Div(Box<LogicalExpr>, Box<LogicalExpr>),
    Mod(Box<LogicalExpr>, Box<LogicalExpr>),
    // Comparisons
    Eq(Box<LogicalExpr>, Box<LogicalExpr>),
    Neq(Box<LogicalExpr>, Box<LogicalExpr>),
    Lt(Box<LogicalExpr>, Box<LogicalExpr>),
    Lte(Box<LogicalExpr>, Box<LogicalExpr>),
    Gt(Box<LogicalExpr>, Box<LogicalExpr>),
    Gte(Box<LogicalExpr>, Box<LogicalExpr>),
    // Boolean logic
    And(Box<LogicalExpr>, Box<LogicalExpr>),
    Or(Box<LogicalExpr>, Box<LogicalExpr>),
    Not(Box<LogicalExpr>),
    Exists(Box<Op>),
}

impl LogicalExpr {
    pub fn get_var(&self) -> Option<&Var> {
        match self {
            Self::Var(v) => Some(v),
            _ => None,
        }
    }

    /// Appends all unique `(var, key)` property accesses in left-to-right traversal order.
    pub fn collect_properties(&self, out: &mut Vec<(Var, String)>) {
        match self {
            Self::Property { var, key } => {
                let pair = (var.clone(), key.clone());
                if !out.contains(&pair) {
                    out.push(pair);
                }
            }
            Self::Var(_) | Self::Param(_) | Self::Literal(_) => {}
            Self::Qualified { target, .. } | Self::QualifiedProperty { target, .. } => {
                target.collect_properties(out)
            }
            Self::Exists(op) => op.collect_properties(out),
            Self::Labels(e) | Self::Properties(e) | Self::Len(e) | Self::Not(e) => {
                e.collect_properties(out)
            }
            Self::Str {
                expr,
                include_edges,
            } => {
                expr.collect_properties(out);
                if let Some(inc) = include_edges {
                    inc.collect_properties(out);
                }
            }
            Self::Aggregate { expr, .. } => {
                if let Some(e) = expr {
                    e.collect_properties(out);
                }
            }
            Self::Add(l, r)
            | Self::Sub(l, r)
            | Self::Mul(l, r)
            | Self::Div(l, r)
            | Self::Mod(l, r)
            | Self::Eq(l, r)
            | Self::Neq(l, r)
            | Self::Lt(l, r)
            | Self::Lte(l, r)
            | Self::Gt(l, r)
            | Self::Gte(l, r)
            | Self::And(l, r)
            | Self::Or(l, r)
            | Self::TensorDistance { lhs: l, rhs: r, .. } => {
                l.collect_properties(out);
                r.collect_properties(out);
            }
            Self::Regex {
                text,
                pattern,
                flags,
            } => {
                text.collect_properties(out);
                pattern.collect_properties(out);
                if let Some(fl) = flags {
                    fl.collect_properties(out);
                }
            }
            Self::EditDistance { lhs, rhs, metric } => {
                lhs.collect_properties(out);
                rhs.collect_properties(out);
                if let Some(m) = metric {
                    m.collect_properties(out);
                }
            }
            Self::Normalize { expr, form } => {
                expr.collect_properties(out);
                if let Some(f) = form {
                    f.collect_properties(out);
                }
            }
            Self::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } => {
                object.collect_properties(out);
                index_name.collect_properties(out);
                query.collect_properties(out);
                if let Some(k) = k1 {
                    k.collect_properties(out);
                }
                if let Some(b) = b {
                    b.collect_properties(out);
                }
            }
            Self::List(items) | Self::Coalesce(items) => {
                for item in items {
                    item.collect_properties(out);
                }
            }
            Self::Dict(entries) => {
                for (_, val) in entries {
                    val.collect_properties(out);
                }
            }
        }
    }

    /// Appends all unique derived expressions (property accesses, `LABELS(?var)`, and `PROPERTIES(?var)`)
    /// in left-to-right traversal order.
    pub fn collect_derived_exprs(&self, out: &mut Vec<DerivedExpr>) {
        match self {
            Self::Property { var, key } => {
                let item = DerivedExpr::Property {
                    var: var.clone(),
                    key: key.clone(),
                };
                if !out.contains(&item) {
                    out.push(item);
                }
            }
            Self::Labels(inner) => {
                if let Self::Var(var) = inner.as_ref() {
                    let item = DerivedExpr::Labels(var.clone());
                    if !out.contains(&item) {
                        out.push(item);
                    }
                } else if let Self::Qualified { target, graph } = inner.as_ref()
                    && let Self::Var(var) = target.as_ref()
                {
                    let item = DerivedExpr::QualifiedLabels {
                        var: var.clone(),
                        graph: graph.clone(),
                    };
                    if !out.contains(&item) {
                        out.push(item);
                    }
                } else {
                    inner.collect_derived_exprs(out);
                }
            }
            Self::Properties(inner) => {
                if let Self::Var(var) = inner.as_ref() {
                    let item = DerivedExpr::Properties(var.clone());
                    if !out.contains(&item) {
                        out.push(item);
                    }
                } else if let Self::Qualified { target, graph } = inner.as_ref()
                    && let Self::Var(var) = target.as_ref()
                {
                    let item = DerivedExpr::QualifiedProperties {
                        var: var.clone(),
                        graph: graph.clone(),
                    };
                    if !out.contains(&item) {
                        out.push(item);
                    }
                } else {
                    inner.collect_derived_exprs(out);
                }
            }
            Self::QualifiedProperty { target, graph, key } => {
                if let Self::Var(var) = target.as_ref() {
                    let item = DerivedExpr::QualifiedProperty {
                        var: var.clone(),
                        graph: graph.clone(),
                        key: key.clone(),
                    };
                    if !out.contains(&item) {
                        out.push(item);
                    }
                } else {
                    target.collect_derived_exprs(out);
                }
            }
            Self::Qualified { target, .. } => target.collect_derived_exprs(out),
            Self::Var(_) | Self::Param(_) | Self::Literal(_) | Self::Exists(_) => {}
            Self::Len(e) | Self::Not(e) => e.collect_derived_exprs(out),
            Self::Str {
                expr,
                include_edges,
            } => {
                expr.collect_derived_exprs(out);
                if let Some(inc) = include_edges {
                    inc.collect_derived_exprs(out);
                }
            }
            Self::Aggregate { expr, .. } => {
                if let Some(e) = expr {
                    e.collect_derived_exprs(out);
                }
            }
            Self::Add(l, r)
            | Self::Sub(l, r)
            | Self::Mul(l, r)
            | Self::Div(l, r)
            | Self::Mod(l, r)
            | Self::Eq(l, r)
            | Self::Neq(l, r)
            | Self::Lt(l, r)
            | Self::Lte(l, r)
            | Self::Gt(l, r)
            | Self::Gte(l, r)
            | Self::And(l, r)
            | Self::Or(l, r)
            | Self::TensorDistance { lhs: l, rhs: r, .. } => {
                l.collect_derived_exprs(out);
                r.collect_derived_exprs(out);
            }
            Self::Regex {
                text,
                pattern,
                flags,
            } => {
                text.collect_derived_exprs(out);
                pattern.collect_derived_exprs(out);
                if let Some(fl) = flags {
                    fl.collect_derived_exprs(out);
                }
            }
            Self::EditDistance { lhs, rhs, metric } => {
                lhs.collect_derived_exprs(out);
                rhs.collect_derived_exprs(out);
                if let Some(m) = metric {
                    m.collect_derived_exprs(out);
                }
            }
            Self::Normalize { expr, form } => {
                expr.collect_derived_exprs(out);
                if let Some(f) = form {
                    f.collect_derived_exprs(out);
                }
            }
            Self::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } => {
                object.collect_derived_exprs(out);
                index_name.collect_derived_exprs(out);
                query.collect_derived_exprs(out);
                if let Some(k) = k1 {
                    k.collect_derived_exprs(out);
                }
                if let Some(b) = b {
                    b.collect_derived_exprs(out);
                }
            }
            Self::List(items) | Self::Coalesce(items) => {
                for item in items {
                    item.collect_derived_exprs(out);
                }
            }
            Self::Dict(entries) => {
                for (_, val) in entries {
                    val.collect_derived_exprs(out);
                }
            }
        }
    }
    /// Appends all unique parameter names referenced in this expression in traversal order.
    pub fn collect_params(&self, out: &mut Vec<String>) {
        match self {
            Self::Param(name) => {
                if !out.contains(name) {
                    out.push(name.clone());
                }
            }
            Self::Qualified { target, graph } | Self::QualifiedProperty { target, graph, .. } => {
                if let GraphRef::Param(p) = graph
                    && !out.contains(p)
                {
                    out.push(p.clone());
                }
                target.collect_params(out);
            }
            Self::Var(_) | Self::Property { .. } | Self::Literal(_) => {}
            Self::Exists(op) => op.collect_params(out),
            Self::Labels(e) | Self::Properties(e) | Self::Len(e) | Self::Not(e) => {
                e.collect_params(out)
            }
            Self::Str {
                expr,
                include_edges,
            } => {
                expr.collect_params(out);
                if let Some(inc) = include_edges {
                    inc.collect_params(out);
                }
            }
            Self::Aggregate { expr, .. } => {
                if let Some(e) = expr {
                    e.collect_params(out);
                }
            }
            Self::Add(l, r)
            | Self::Sub(l, r)
            | Self::Mul(l, r)
            | Self::Div(l, r)
            | Self::Mod(l, r)
            | Self::Eq(l, r)
            | Self::Neq(l, r)
            | Self::Lt(l, r)
            | Self::Lte(l, r)
            | Self::Gt(l, r)
            | Self::Gte(l, r)
            | Self::And(l, r)
            | Self::Or(l, r)
            | Self::TensorDistance { lhs: l, rhs: r, .. } => {
                l.collect_params(out);
                r.collect_params(out);
            }
            Self::Regex {
                text,
                pattern,
                flags,
            } => {
                text.collect_params(out);
                pattern.collect_params(out);
                if let Some(fl) = flags {
                    fl.collect_params(out);
                }
            }
            Self::EditDistance { lhs, rhs, metric } => {
                lhs.collect_params(out);
                rhs.collect_params(out);
                if let Some(m) = metric {
                    m.collect_params(out);
                }
            }
            Self::Normalize { expr, form } => {
                expr.collect_params(out);
                if let Some(f) = form {
                    f.collect_params(out);
                }
            }
            Self::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } => {
                object.collect_params(out);
                index_name.collect_params(out);
                query.collect_params(out);
                if let Some(k) = k1 {
                    k.collect_params(out);
                }
                if let Some(b) = b {
                    b.collect_params(out);
                }
            }
            Self::List(items) | Self::Coalesce(items) => {
                for item in items {
                    item.collect_params(out);
                }
            }
            Self::Dict(entries) => {
                for (_, val) in entries {
                    val.collect_params(out);
                }
            }
        }
    }

    /// Returns `true` if this expression contains an `EXISTS { ... }` subquery anywhere inside.
    pub fn contains_exists(&self) -> bool {
        match self {
            Self::Exists(_) => true,
            Self::Var(_) | Self::Param(_) | Self::Property { .. } | Self::Literal(_) => false,
            Self::Qualified { target, .. } | Self::QualifiedProperty { target, .. } => {
                target.contains_exists()
            }
            Self::Labels(e) | Self::Properties(e) | Self::Len(e) | Self::Not(e) => {
                e.contains_exists()
            }
            Self::Str {
                expr,
                include_edges,
            } => {
                expr.contains_exists()
                    || include_edges.as_deref().is_some_and(Self::contains_exists)
            }
            Self::Aggregate { expr, .. } => expr.as_deref().is_some_and(Self::contains_exists),
            Self::Add(l, r)
            | Self::Sub(l, r)
            | Self::Mul(l, r)
            | Self::Div(l, r)
            | Self::Mod(l, r)
            | Self::Eq(l, r)
            | Self::Neq(l, r)
            | Self::Lt(l, r)
            | Self::Lte(l, r)
            | Self::Gt(l, r)
            | Self::Gte(l, r)
            | Self::And(l, r)
            | Self::Or(l, r)
            | Self::TensorDistance { lhs: l, rhs: r, .. } => {
                l.contains_exists() || r.contains_exists()
            }
            Self::Regex {
                text,
                pattern,
                flags,
            } => {
                text.contains_exists()
                    || pattern.contains_exists()
                    || flags.as_deref().is_some_and(Self::contains_exists)
            }
            Self::EditDistance { lhs, rhs, metric } => {
                lhs.contains_exists()
                    || rhs.contains_exists()
                    || metric.as_deref().is_some_and(Self::contains_exists)
            }
            Self::Normalize { expr, form } => {
                expr.contains_exists() || form.as_deref().is_some_and(Self::contains_exists)
            }
            Self::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } => {
                object.contains_exists()
                    || index_name.contains_exists()
                    || query.contains_exists()
                    || k1.as_deref().is_some_and(Self::contains_exists)
                    || b.as_deref().is_some_and(Self::contains_exists)
            }
            Self::List(items) | Self::Coalesce(items) => items.iter().any(Self::contains_exists),
            Self::Dict(entries) => entries.iter().any(|(_, v)| v.contains_exists()),
        }
    }

    /// Collects all variables referenced anywhere inside this expression.
    pub fn collect_vars(&self, out: &mut HashSet<Var>) {
        match self {
            Self::Var(v) | Self::Property { var: v, .. } => {
                out.insert(v.clone());
            }
            Self::Qualified { target, .. } | Self::QualifiedProperty { target, .. } => {
                target.collect_vars(out);
            }
            Self::Param(_) | Self::Literal(_) => {}
            Self::Exists(op) => op.collect_referenced_vars(out),
            Self::Labels(e) | Self::Properties(e) | Self::Len(e) | Self::Not(e) => {
                e.collect_vars(out)
            }
            Self::Str {
                expr,
                include_edges,
            } => {
                expr.collect_vars(out);
                if let Some(inc) = include_edges {
                    inc.collect_vars(out);
                }
            }
            Self::Aggregate { expr, .. } => {
                if let Some(e) = expr {
                    e.collect_vars(out);
                }
            }
            Self::Add(l, r)
            | Self::Sub(l, r)
            | Self::Mul(l, r)
            | Self::Div(l, r)
            | Self::Mod(l, r)
            | Self::Eq(l, r)
            | Self::Neq(l, r)
            | Self::Lt(l, r)
            | Self::Lte(l, r)
            | Self::Gt(l, r)
            | Self::Gte(l, r)
            | Self::And(l, r)
            | Self::Or(l, r)
            | Self::TensorDistance { lhs: l, rhs: r, .. } => {
                l.collect_vars(out);
                r.collect_vars(out);
            }
            Self::Regex {
                text,
                pattern,
                flags,
            } => {
                text.collect_vars(out);
                pattern.collect_vars(out);
                if let Some(fl) = flags {
                    fl.collect_vars(out);
                }
            }
            Self::EditDistance { lhs, rhs, metric } => {
                lhs.collect_vars(out);
                rhs.collect_vars(out);
                if let Some(m) = metric {
                    m.collect_vars(out);
                }
            }
            Self::Normalize { expr, form } => {
                expr.collect_vars(out);
                if let Some(f) = form {
                    f.collect_vars(out);
                }
            }
            Self::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } => {
                object.collect_vars(out);
                index_name.collect_vars(out);
                query.collect_vars(out);
                if let Some(k) = k1 {
                    k.collect_vars(out);
                }
                if let Some(b) = b {
                    b.collect_vars(out);
                }
            }
            Self::List(items) | Self::Coalesce(items) => {
                for item in items {
                    item.collect_vars(out);
                }
            }
            Self::Dict(entries) => {
                for (_, val) in entries {
                    val.collect_vars(out);
                }
            }
        }
    }

    /// Synchronizes all embedded `Var` copies with their final canonical definitions in `var_mgr`.
    pub fn refresh_vars(&mut self, var_mgr: &VarManager) {
        match self {
            Self::Var(v) | Self::Property { var: v, .. } => var_mgr.refresh_var(v),
            Self::Qualified { target, .. } | Self::QualifiedProperty { target, .. } => {
                target.refresh_vars(var_mgr);
            }
            Self::Param(_) | Self::Literal(_) => {}
            Self::Exists(op) => op.refresh_vars(var_mgr),
            Self::Labels(e) | Self::Properties(e) | Self::Len(e) | Self::Not(e) => {
                e.refresh_vars(var_mgr)
            }
            Self::Str {
                expr,
                include_edges,
            } => {
                expr.refresh_vars(var_mgr);
                if let Some(inc) = include_edges {
                    inc.refresh_vars(var_mgr);
                }
            }
            Self::Aggregate { expr, .. } => {
                if let Some(e) = expr {
                    e.refresh_vars(var_mgr);
                }
            }
            Self::Add(l, r)
            | Self::Sub(l, r)
            | Self::Mul(l, r)
            | Self::Div(l, r)
            | Self::Mod(l, r)
            | Self::Eq(l, r)
            | Self::Neq(l, r)
            | Self::Lt(l, r)
            | Self::Lte(l, r)
            | Self::Gt(l, r)
            | Self::Gte(l, r)
            | Self::And(l, r)
            | Self::Or(l, r)
            | Self::TensorDistance { lhs: l, rhs: r, .. } => {
                l.refresh_vars(var_mgr);
                r.refresh_vars(var_mgr);
            }
            Self::Regex {
                text,
                pattern,
                flags,
            } => {
                text.refresh_vars(var_mgr);
                pattern.refresh_vars(var_mgr);
                if let Some(fl) = flags {
                    fl.refresh_vars(var_mgr);
                }
            }
            Self::EditDistance { lhs, rhs, metric } => {
                lhs.refresh_vars(var_mgr);
                rhs.refresh_vars(var_mgr);
                if let Some(m) = metric {
                    m.refresh_vars(var_mgr);
                }
            }
            Self::Normalize { expr, form } => {
                expr.refresh_vars(var_mgr);
                if let Some(f) = form {
                    f.refresh_vars(var_mgr);
                }
            }
            Self::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } => {
                object.refresh_vars(var_mgr);
                index_name.refresh_vars(var_mgr);
                query.refresh_vars(var_mgr);
                if let Some(k) = k1 {
                    k.refresh_vars(var_mgr);
                }
                if let Some(b) = b {
                    b.refresh_vars(var_mgr);
                }
            }
            Self::List(items) | Self::Coalesce(items) => {
                for item in items {
                    item.refresh_vars(var_mgr);
                }
            }
            Self::Dict(entries) => {
                for (_, val) in entries {
                    val.refresh_vars(var_mgr);
                }
            }
        }
    }
}

impl fmt::Display for LogicalExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Var(v) => write!(f, "{}", v),
            Self::Param(name) => write!(f, "${}", name),
            Self::Property { var, key } => write!(f, "{}.{}", var, key),
            Self::Qualified { target, graph } => write!(f, "{}@{}", target, graph),
            Self::QualifiedProperty { target, graph, key } => {
                write!(f, "{}@{}.{}", target, graph, key)
            }
            Self::Labels(e) => write!(f, "LABELS({})", e),
            Self::Properties(e) => write!(f, "PROPERTIES({})", e),
            Self::Str {
                expr,
                include_edges: Some(inc),
            } => write!(f, "STR({}, {})", expr, inc),
            Self::Str {
                expr,
                include_edges: None,
            } => write!(f, "STR({})", expr),
            Self::Len(e) => write!(f, "LEN({})", e),
            Self::Normalize {
                expr,
                form: Some(fm),
            } => write!(f, "NORMALIZE({}, {})", expr, fm),
            Self::Normalize { expr, form: None } => write!(f, "NORMALIZE({})", expr),
            Self::TensorDistance { metric, lhs, rhs } => write!(f, "{}({}, {})", metric, lhs, rhs),
            Self::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } => {
                write!(f, "BM25_SCORE({}, {}, {}", object, index_name, query)?;
                if let Some(k) = k1 {
                    write!(f, ", {}", k)?;
                }
                if let Some(b) = b {
                    write!(f, ", {}", b)?;
                }
                write!(f, ")")
            }
            Self::Regex {
                text,
                pattern,
                flags: Some(fl),
            } => write!(f, "REGEX({}, {}, {})", text, pattern, fl),
            Self::Regex {
                text,
                pattern,
                flags: None,
            } => write!(f, "REGEX({}, {})", text, pattern),
            Self::EditDistance {
                lhs,
                rhs,
                metric: Some(m),
            } => write!(f, "EDIT_DISTANCE({}, {}, {})", lhs, rhs, m),
            Self::EditDistance {
                lhs,
                rhs,
                metric: None,
            } => write!(f, "EDIT_DISTANCE({}, {})", lhs, rhs),
            Self::Aggregate {
                kind,
                expr,
                distinct,
            } => {
                let d = if *distinct { "DISTINCT " } else { "" };
                match expr {
                    None => write!(f, "{}({}*)", kind, d),
                    Some(e) => write!(f, "{}({}{})", kind, d, e),
                }
            }
            // Decimal's Debug shows raw units; print its value like the other literals.
            Self::Literal(Value::Decimal(d)) => write!(f, "Decimal({})", d),
            Self::Literal(val) => write!(f, "{:?}", val),
            Self::List(items) => {
                write!(f, "[")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", item)?;
                }
                write!(f, "]")
            }
            Self::Dict(entries) => {
                write!(f, "{{")?;
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}: {}", k, v)?;
                }
                write!(f, "}}")
            }
            Self::Coalesce(args) => {
                write!(f, "COALESCE(")?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", arg)?;
                }
                write!(f, ")")
            }
            Self::Add(l, r) => write!(f, "({} + {})", l, r),
            Self::Sub(l, r) => write!(f, "({} - {})", l, r),
            Self::Mul(l, r) => write!(f, "({} * {})", l, r),
            Self::Div(l, r) => write!(f, "({} / {})", l, r),
            Self::Mod(l, r) => write!(f, "({} % {})", l, r),
            Self::Eq(l, r) => write!(f, "({} == {})", l, r),
            Self::Neq(l, r) => write!(f, "({} != {})", l, r),
            Self::Lt(l, r) => write!(f, "({} < {})", l, r),
            Self::Lte(l, r) => write!(f, "({} <= {})", l, r),
            Self::Gt(l, r) => write!(f, "({} > {})", l, r),
            Self::Gte(l, r) => write!(f, "({} >= {})", l, r),
            Self::And(l, r) => write!(f, "({} && {})", l, r),
            Self::Or(l, r) => write!(f, "({} || {})", l, r),
            Self::Not(e) => write!(f, "!({})", e),
            Self::Exists(_) => write!(f, "EXISTS {{ ... }}"),
        }
    }
}

// Fluent expression constructors
pub fn log_var(var: Var) -> LogicalExpr {
    LogicalExpr::Var(var)
}

pub fn log_param(name: impl Into<String>) -> LogicalExpr {
    LogicalExpr::Param(name.into())
}

pub fn log_prop(var: Var, key: impl Into<String>) -> LogicalExpr {
    LogicalExpr::Property {
        var,
        key: key.into(),
    }
}

pub fn log_labels(expr: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Labels(Box::new(expr))
}

pub fn log_properties(expr: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Properties(Box::new(expr))
}

pub fn log_str(expr: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Str {
        expr: Box::new(expr),
        include_edges: None,
    }
}

pub fn log_len(expr: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Len(Box::new(expr))
}

pub fn log_normalize(expr: LogicalExpr, form: Option<LogicalExpr>) -> LogicalExpr {
    LogicalExpr::Normalize {
        expr: Box::new(expr),
        form: form.map(Box::new),
    }
}

pub fn log_regex(
    text: LogicalExpr,
    pattern: LogicalExpr,
    flags: Option<LogicalExpr>,
) -> LogicalExpr {
    LogicalExpr::Regex {
        text: Box::new(text),
        pattern: Box::new(pattern),
        flags: flags.map(Box::new),
    }
}

pub fn log_edit_distance(
    lhs: LogicalExpr,
    rhs: LogicalExpr,
    metric: Option<LogicalExpr>,
) -> LogicalExpr {
    LogicalExpr::EditDistance {
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
        metric: metric.map(Box::new),
    }
}

pub fn log_val(val: impl Into<Value>) -> LogicalExpr {
    LogicalExpr::Literal(val.into())
}

pub fn log_list(items: Vec<LogicalExpr>) -> LogicalExpr {
    LogicalExpr::List(items)
}

pub fn log_dict(entries: Vec<(String, LogicalExpr)>) -> LogicalExpr {
    LogicalExpr::Dict(entries)
}

pub fn log_coalesce(args: Vec<LogicalExpr>) -> LogicalExpr {
    LogicalExpr::Coalesce(args)
}

pub fn log_eq(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Eq(Box::new(left), Box::new(right))
}

pub fn log_neq(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Neq(Box::new(left), Box::new(right))
}

pub fn log_lt(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Lt(Box::new(left), Box::new(right))
}

pub fn log_lte(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Lte(Box::new(left), Box::new(right))
}

pub fn log_gt(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Gt(Box::new(left), Box::new(right))
}

pub fn log_gte(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Gte(Box::new(left), Box::new(right))
}

pub fn log_and(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::And(Box::new(left), Box::new(right))
}

pub fn log_or(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Or(Box::new(left), Box::new(right))
}

pub fn log_not(expr: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Not(Box::new(expr))
}

pub fn log_add(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Add(Box::new(left), Box::new(right))
}

pub fn log_sub(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Sub(Box::new(left), Box::new(right))
}

pub fn log_mul(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Mul(Box::new(left), Box::new(right))
}

pub fn log_div(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Div(Box::new(left), Box::new(right))
}

pub fn log_mod(left: LogicalExpr, right: LogicalExpr) -> LogicalExpr {
    LogicalExpr::Mod(Box::new(left), Box::new(right))
}
