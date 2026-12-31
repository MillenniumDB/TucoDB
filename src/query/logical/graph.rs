//! Multi-graph AST references (`GraphRef`) and static scope / qualification validation.
//!
//! Enforces the rules specified in `docs/dev/multi_graph_guide.md` at parse time:
//! - Single-graph queries without `USE`/`GRAPH`/`@graph` skip validation in O(1).
//! - Single-graph scopes (`|G_scope| == 1`, including inside a `GRAPH g { ... }` block) allow
//!   unqualified `?p.prop`, `LABELS(?p)`, `PROPERTIES(?p)`, `BM25_SCORE(?p, ...)`, `DESCRIBE ?p`.
//! - Multi-graph scopes (`|G_scope| >= 2`, counting distinct `$param` references statically)
//!   require explicit `@<graph>` qualification on every graph-dependent operation.
//! - Edge variables cannot span multiple graphs, cannot be qualified with the wrong graph, and
//!   cannot be mutated when bound in a graph other than the single write target.

use std::collections::{BTreeSet, HashMap};
use std::fmt;

use crate::catalog::{GraphSlot, Value};
use crate::query::logical::expr::LogicalExpr;
use crate::query::logical::op::{DescribeTarget, Op};
use crate::query::logical::pattern::OpBasicGraphPattern;
use crate::query::logical::update::{DeleteTarget, UpdateAction};
use crate::query::params::Params;
use crate::query::parser::lexer::{Lexer, TokenKind};
use crate::workspace::{format_graph_ref, validate_graph_name};

/// A syntactic reference to a graph in `USE`, `GRAPH { ... }`, or `@<graph>`.
///
/// Must be known before execution: a plain identifier, a quoted graph path (`"org/team/finance"`),
/// or a query parameter (`$param`). Query variables (`?g`) are rejected during parsing.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GraphRef {
    /// Static logical graph name or alias (`social`, `"org/team/finance"`, `default`).
    Name(String),
    /// Query parameter name (without leading `$`) that must bind to a `Value::String`.
    Param(String),
}

impl GraphRef {
    /// Validates a static name or resolves a `$param` against `params` (when provided).
    ///
    /// Returns `Ok(Some(resolved))` if the concrete graph name is known now (`Name` or bound
    /// `Param`), or `Ok(None)` if `Param` was parsed without a `Params` map (e.g. `parse_query`).
    pub fn validate_with_params(
        &self,
        params: Option<&Params>,
        aliases: &HashMap<String, GraphKey>,
    ) -> Result<Option<String>, String> {
        match self {
            Self::Name(name) => {
                if name == "default" || aliases.contains_key(name) {
                    return Ok(Some(name.clone()));
                }
                validate_graph_name(name).map_err(|e| e.to_string())?;
                Ok(Some(name.clone()))
            }
            Self::Param(param_name) => {
                let Some(params) = params else {
                    return Ok(None);
                };
                let val = params
                    .get(param_name)
                    .ok_or_else(|| format!("Missing parameter '${param_name}' for graph name"))?;
                let Value::String(s) = val else {
                    return Err(format!(
                        "Graph name parameter '${param_name}' must be a string, got {val}"
                    ));
                };
                if s.as_ref() != "default" {
                    validate_graph_name(s.as_ref()).map_err(|e| e.to_string())?;
                }
                Ok(Some(s.to_string()))
            }
        }
    }
}

impl fmt::Display for GraphRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(name) => write!(f, "{}", format_graph_ref(name)),
            Self::Param(p) => write!(f, "${p}"),
        }
    }
}

/// Static syntactic identity of a graph used by the scope analyzer.
///
/// Distinct `$param` references (`Param("g1")` vs `Param("g2")`) intentionally remain distinct
/// keys even when bound to the same runtime string so query templates have consistent static
/// validity independent of parameter values.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GraphKey {
    Default,
    Named(String),
    Param(String),
}

impl fmt::Display for GraphKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => write!(f, "default"),
            Self::Named(n) => write!(f, "{}", format_graph_ref(n)),
            Self::Param(p) => write!(f, "${p}"),
        }
    }
}

/// Returns `true` if `op` contains any multi-graph syntax (`USE`, `GRAPH { ... }`, or `@graph`).
pub fn op_uses_multi_graph(op: &Op) -> bool {
    match op {
        Op::GraphScope { .. } => true,
        Op::BasicGraphPattern(_)
        | Op::UnitTable
        | Op::ShowIndexes { .. }
        | Op::ShowTextIndexes { .. }
        | Op::ShowBm25Indexes { .. } => false,
        Op::Where { op, expr } | Op::Having { op, expr } => {
            op_uses_multi_graph(op) || expr_uses_multi_graph(expr)
        }
        Op::Let { op, bindings } => {
            op_uses_multi_graph(op) || bindings.iter().any(|(_, e)| expr_uses_multi_graph(e))
        }
        Op::OrderBy { op, items, .. } => {
            op_uses_multi_graph(op) || items.iter().any(expr_uses_multi_graph)
        }
        Op::TopK {
            op,
            items,
            distinct_exprs,
            ..
        } => {
            op_uses_multi_graph(op)
                || items.iter().any(expr_uses_multi_graph)
                || distinct_exprs.iter().any(expr_uses_multi_graph)
        }
        Op::GroupBy {
            op,
            group_items,
            aggregates,
        } => {
            op_uses_multi_graph(op)
                || group_items.iter().any(|(e, _)| expr_uses_multi_graph(e))
                || aggregates
                    .iter()
                    .any(|a| a.expr.as_ref().is_some_and(expr_uses_multi_graph))
        }
        Op::Return { op, projection, .. } => {
            op_uses_multi_graph(op) || projection.iter().any(|(e, _)| expr_uses_multi_graph(e))
        }
        Op::Sequence(ops) => ops.iter().any(op_uses_multi_graph),
        Op::Optional { left, right }
        | Op::SemiJoin { left, right }
        | Op::AntiJoin { left, right } => op_uses_multi_graph(left) || op_uses_multi_graph(right),
        Op::HashJoin {
            left,
            right,
            left_keys,
            right_keys,
        } => {
            op_uses_multi_graph(left)
                || op_uses_multi_graph(right)
                || left_keys.iter().any(expr_uses_multi_graph)
                || right_keys.iter().any(expr_uses_multi_graph)
        }
        Op::Union { branches, .. } => branches.iter().any(|(b, _)| op_uses_multi_graph(b)),
        Op::Explain { op, .. } => op_uses_multi_graph(op),
        Op::Update { input, actions } => {
            input.as_deref().is_some_and(op_uses_multi_graph)
                || actions.iter().any(action_uses_multi_graph)
        }
        Op::Call { args, .. } => args.exprs().any(expr_uses_multi_graph),
        Op::CallSubquery {
            input, subquery, ..
        } => op_uses_multi_graph(input) || op_uses_multi_graph(subquery),
        Op::Describe { input, target, .. } => {
            input.as_deref().is_some_and(op_uses_multi_graph)
                || matches!(target, DescribeTarget::Qualified { .. })
        }
    }
}

fn action_uses_multi_graph(action: &UpdateAction) -> bool {
    match action {
        UpdateAction::InsertNode { properties, .. }
        | UpdateAction::InsertEdge { properties, .. } => {
            properties.iter().any(|(_, e)| expr_uses_multi_graph(e))
        }
        UpdateAction::SetProperty { value, .. } => expr_uses_multi_graph(value),
        _ => false,
    }
}

fn expr_uses_multi_graph(expr: &LogicalExpr) -> bool {
    match expr {
        LogicalExpr::Qualified { .. } | LogicalExpr::QualifiedProperty { .. } => true,
        LogicalExpr::Var(_)
        | LogicalExpr::Param(_)
        | LogicalExpr::Property { .. }
        | LogicalExpr::Literal(_) => false,
        LogicalExpr::Exists(op) => op_uses_multi_graph(op),
        LogicalExpr::Labels(e)
        | LogicalExpr::Properties(e)
        | LogicalExpr::Len(e)
        | LogicalExpr::Not(e) => expr_uses_multi_graph(e),
        LogicalExpr::Str {
            expr,
            include_edges,
        } => {
            expr_uses_multi_graph(expr)
                || include_edges.as_deref().is_some_and(expr_uses_multi_graph)
        }
        LogicalExpr::Normalize { expr, form } => {
            expr_uses_multi_graph(expr) || form.as_deref().is_some_and(expr_uses_multi_graph)
        }
        LogicalExpr::Regex {
            text,
            pattern,
            flags,
        } => {
            expr_uses_multi_graph(text)
                || expr_uses_multi_graph(pattern)
                || flags.as_deref().is_some_and(expr_uses_multi_graph)
        }
        LogicalExpr::EditDistance { lhs, rhs, metric } => {
            expr_uses_multi_graph(lhs)
                || expr_uses_multi_graph(rhs)
                || metric.as_deref().is_some_and(expr_uses_multi_graph)
        }
        LogicalExpr::Bm25Score {
            object,
            index_name,
            query,
            k1,
            b,
        } => {
            expr_uses_multi_graph(object)
                || expr_uses_multi_graph(index_name)
                || expr_uses_multi_graph(query)
                || k1.as_deref().is_some_and(expr_uses_multi_graph)
                || b.as_deref().is_some_and(expr_uses_multi_graph)
        }
        LogicalExpr::Aggregate { expr, .. } => expr.as_deref().is_some_and(expr_uses_multi_graph),
        LogicalExpr::List(items) | LogicalExpr::Coalesce(items) => {
            items.iter().any(expr_uses_multi_graph)
        }
        LogicalExpr::Dict(entries) => entries.iter().any(|(_, v)| expr_uses_multi_graph(v)),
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
            expr_uses_multi_graph(l) || expr_uses_multi_graph(r)
        }
    }
}

/// Validates multi-graph scoping, alias uniqueness, `$param` graph names, mandatory `@graph`
/// qualification in multi-graph contexts, edge graph-locality, and single-writer update rules.
pub fn validate_multi_graph_op(op: &Op, params: Option<&Params>) -> Result<(), String> {
    if !op_uses_multi_graph(op) {
        return Ok(());
    }
    validate_root_op(op, params)
}

fn validate_root_op(op: &Op, params: Option<&Params>) -> Result<(), String> {
    match op {
        Op::Explain { op: inner, .. } => validate_root_op(inner, params),
        Op::Union { branches, .. } => {
            for (branch, _) in branches {
                validate_query_scope(branch, None, params, &HashMap::new())?;
            }
            Ok(())
        }
        other => validate_query_scope(other, None, params, &HashMap::new()),
    }
}

/// Per-scope static analysis state.
struct ScopeState<'a> {
    params: Option<&'a Params>,
    aliases: HashMap<String, GraphKey>,
    edge_graphs: HashMap<String, GraphKey>,
    graphs_in_scope: BTreeSet<GraphKey>,
}

impl<'a> ScopeState<'a> {
    fn new(params: Option<&'a Params>, parent_aliases: &HashMap<String, GraphKey>) -> Self {
        Self {
            params,
            aliases: parent_aliases.clone(),
            edge_graphs: HashMap::new(),
            graphs_in_scope: BTreeSet::new(),
        }
    }

    fn resolve_ref(&self, gref: &GraphRef) -> Result<GraphKey, String> {
        gref.validate_with_params(self.params, &self.aliases)?;
        Ok(match gref {
            GraphRef::Name(name) => {
                if let Some(target) = self.aliases.get(name) {
                    target.clone()
                } else if name == "default" {
                    GraphKey::Default
                } else {
                    GraphKey::Named(name.clone())
                }
            }
            GraphRef::Param(p) => GraphKey::Param(p.clone()),
        })
    }

    fn register_alias(&mut self, alias: &str, key: &GraphKey) -> Result<(), String> {
        if let Some(prev) = self.aliases.get(alias)
            && prev != key
        {
            return Err(format!(
                "Duplicate graph alias '{alias}': already bound to '{prev}', cannot rebind to '{key}'"
            ));
        }
        self.aliases.insert(alias.to_string(), key.clone());
        Ok(())
    }

    fn record_edge_var(&mut self, var_name: &str, graph: &GraphKey) -> Result<(), String> {
        if let Some(prev) = self.edge_graphs.get(var_name)
            && prev != graph
        {
            return Err(format!(
                "Edge variable ?{var_name} cannot span multiple graphs ({prev}, {graph})"
            ));
        }
        self.edge_graphs.insert(var_name.to_string(), graph.clone());
        Ok(())
    }

    fn format_graphs(&self) -> String {
        self.graphs_in_scope
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn validate_subquery_scope(
    op: &Op,
    inherited_ambient: Option<GraphKey>,
    params: Option<&Params>,
    parent_aliases: &HashMap<String, GraphKey>,
) -> Result<(), String> {
    match op {
        Op::Union { branches, .. } => {
            for (branch, _) in branches {
                validate_query_scope(branch, inherited_ambient.clone(), params, parent_aliases)?;
            }
            Ok(())
        }
        other => validate_query_scope(other, inherited_ambient, params, parent_aliases),
    }
}

fn validate_query_scope(
    op: &Op,
    inherited_ambient: Option<GraphKey>,
    params: Option<&Params>,
    parent_aliases: &HashMap<String, GraphKey>,
) -> Result<(), String> {
    let mut state = ScopeState::new(params, parent_aliases);

    // If top-level query starts with `USE <g> [AS <alias>]`, unwrap it as the ambient graph.
    let (ambient, body) = match op {
        Op::GraphScope {
            graph,
            alias,
            op: inner,
            ..
        } => {
            let key = state.resolve_ref(graph)?;
            if let Some(a) = alias {
                state.register_alias(a, &key)?;
            }
            state.graphs_in_scope.insert(key.clone());
            (Some(key), inner.as_ref())
        }
        other => {
            if let Some(ref amb) = inherited_ambient {
                state.graphs_in_scope.insert(amb.clone());
            }
            (inherited_ambient, other)
        }
    };

    // Pass 1: Collect all aliases, graphs in scope, and edge-variable provenance across the body.
    collect_scope_info(body, &ambient, &mut state)?;

    // Pass 2: Enforce qualification rules in outer clauses and recursively validate nested
    // `GRAPH g { ... }` blocks with their own local single- vs multi-graph scope.
    let is_multi_graph = state.graphs_in_scope.len() >= 2;
    check_op_rules(body, &ambient, is_multi_graph, &state)
}

fn collect_bgp_edges(
    bgp: &OpBasicGraphPattern,
    active_graph: &GraphKey,
    state: &mut ScopeState<'_>,
) -> Result<(), String> {
    for edge in &bgp.edges {
        if let Some(v) = edge.edge.get_var()
            && !v.is_anonymous()
        {
            state.record_edge_var(&v.name, active_graph)?;
        }
    }
    for ep in &bgp.edge_properties {
        if let Some(v) = ep.edge.get_var()
            && !v.is_anonymous()
        {
            state.record_edge_var(&v.name, active_graph)?;
        }
    }
    Ok(())
}

fn collect_scope_info(
    op: &Op,
    ambient: &Option<GraphKey>,
    state: &mut ScopeState<'_>,
) -> Result<(), String> {
    match op {
        Op::GraphScope {
            graph,
            alias,
            op: inner,
            ..
        } => {
            let key = state.resolve_ref(graph)?;
            if let Some(a) = alias {
                state.register_alias(a, &key)?;
            }
            state.graphs_in_scope.insert(key.clone());
            collect_scope_info(inner, &Some(key), state)
        }
        Op::BasicGraphPattern(bgp) => {
            let active = ambient.clone().unwrap_or(GraphKey::Default);
            state.graphs_in_scope.insert(active.clone());
            collect_bgp_edges(bgp, &active, state)
        }
        Op::Where { op, expr } | Op::Having { op, expr } => {
            collect_scope_info(op, ambient, state)?;
            collect_expr_graphs(expr, ambient, state)
        }
        Op::Let { op, bindings } => {
            collect_scope_info(op, ambient, state)?;
            for (_, e) in bindings {
                collect_expr_graphs(e, ambient, state)?;
            }
            Ok(())
        }
        Op::OrderBy { op, items, .. } => {
            collect_scope_info(op, ambient, state)?;
            for e in items {
                collect_expr_graphs(e, ambient, state)?;
            }
            Ok(())
        }
        Op::TopK {
            op,
            items,
            distinct_exprs,
            ..
        } => {
            collect_scope_info(op, ambient, state)?;
            for e in items.iter().chain(distinct_exprs.iter()) {
                collect_expr_graphs(e, ambient, state)?;
            }
            Ok(())
        }
        Op::GroupBy {
            op,
            group_items,
            aggregates,
        } => {
            collect_scope_info(op, ambient, state)?;
            for (e, _) in group_items {
                collect_expr_graphs(e, ambient, state)?;
            }
            for agg in aggregates {
                if let Some(e) = &agg.expr {
                    collect_expr_graphs(e, ambient, state)?;
                }
            }
            Ok(())
        }
        Op::Return { op, projection, .. } => {
            collect_scope_info(op, ambient, state)?;
            for (e, _) in projection {
                collect_expr_graphs(e, ambient, state)?;
            }
            Ok(())
        }
        Op::Sequence(ops) => {
            for child in ops {
                collect_scope_info(child, ambient, state)?;
            }
            Ok(())
        }
        Op::Optional { left, right }
        | Op::SemiJoin { left, right }
        | Op::AntiJoin { left, right } => {
            collect_scope_info(left, ambient, state)?;
            collect_scope_info(right, ambient, state)
        }
        Op::HashJoin {
            left,
            right,
            left_keys,
            right_keys,
        } => {
            collect_scope_info(left, ambient, state)?;
            collect_scope_info(right, ambient, state)?;
            for e in left_keys.iter().chain(right_keys.iter()) {
                collect_expr_graphs(e, ambient, state)?;
            }
            Ok(())
        }
        Op::Union { branches, .. } => {
            for (b, _) in branches {
                collect_scope_info(b, ambient, state)?;
            }
            Ok(())
        }
        Op::Explain { op, .. } => collect_scope_info(op, ambient, state),
        Op::Update { input, actions } => {
            if let Some(inp) = input {
                collect_scope_info(inp, ambient, state)?;
            }
            for action in actions {
                match action {
                    UpdateAction::InsertNode { properties, .. }
                    | UpdateAction::InsertEdge { properties, .. } => {
                        for (_, e) in properties {
                            collect_expr_graphs(e, ambient, state)?;
                        }
                    }
                    UpdateAction::SetProperty { value, .. } => {
                        collect_expr_graphs(value, ambient, state)?;
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        Op::Call { args, .. } => {
            for e in args.exprs() {
                collect_expr_graphs(e, ambient, state)?;
            }
            Ok(())
        }
        Op::CallSubquery { input, .. } => {
            // Do NOT pull graphs encapsulated inside `CALL { USE h ... }` into the outer scope's
            // `graphs_in_scope`: the subquery is an isolated graph context.
            collect_scope_info(input, ambient, state)
        }
        Op::Describe { input, target, .. } => {
            if let Some(inp) = input {
                collect_scope_info(inp, ambient, state)?;
            }
            if let DescribeTarget::Qualified { graph, .. } = target {
                let key = state.resolve_ref(graph)?;
                state.graphs_in_scope.insert(key);
            }
            Ok(())
        }
        Op::UnitTable
        | Op::ShowIndexes { .. }
        | Op::ShowTextIndexes { .. }
        | Op::ShowBm25Indexes { .. } => Ok(()),
    }
}

fn collect_expr_graphs(
    expr: &LogicalExpr,
    ambient: &Option<GraphKey>,
    state: &mut ScopeState<'_>,
) -> Result<(), String> {
    match expr {
        LogicalExpr::Qualified { target, graph } => {
            let key = state.resolve_ref(graph)?;
            state.graphs_in_scope.insert(key);
            collect_expr_graphs(target, ambient, state)
        }
        LogicalExpr::QualifiedProperty { target, graph, .. } => {
            let key = state.resolve_ref(graph)?;
            state.graphs_in_scope.insert(key);
            collect_expr_graphs(target, ambient, state)
        }
        LogicalExpr::Exists(sub_op) => collect_scope_info(sub_op, ambient, state),
        LogicalExpr::Var(_)
        | LogicalExpr::Param(_)
        | LogicalExpr::Property { .. }
        | LogicalExpr::Literal(_) => Ok(()),
        LogicalExpr::Labels(e)
        | LogicalExpr::Properties(e)
        | LogicalExpr::Len(e)
        | LogicalExpr::Not(e) => collect_expr_graphs(e, ambient, state),
        LogicalExpr::Str {
            expr,
            include_edges,
        } => {
            collect_expr_graphs(expr, ambient, state)?;
            if let Some(inc) = include_edges {
                collect_expr_graphs(inc, ambient, state)?;
            }
            Ok(())
        }
        LogicalExpr::Normalize { expr, form } => {
            collect_expr_graphs(expr, ambient, state)?;
            if let Some(f) = form {
                collect_expr_graphs(f, ambient, state)?;
            }
            Ok(())
        }
        LogicalExpr::Regex {
            text,
            pattern,
            flags,
        } => {
            collect_expr_graphs(text, ambient, state)?;
            collect_expr_graphs(pattern, ambient, state)?;
            if let Some(fl) = flags {
                collect_expr_graphs(fl, ambient, state)?;
            }
            Ok(())
        }
        LogicalExpr::EditDistance { lhs, rhs, metric } => {
            collect_expr_graphs(lhs, ambient, state)?;
            collect_expr_graphs(rhs, ambient, state)?;
            if let Some(m) = metric {
                collect_expr_graphs(m, ambient, state)?;
            }
            Ok(())
        }
        LogicalExpr::Bm25Score {
            object,
            index_name,
            query,
            k1,
            b,
        } => {
            collect_expr_graphs(object, ambient, state)?;
            collect_expr_graphs(index_name, ambient, state)?;
            collect_expr_graphs(query, ambient, state)?;
            if let Some(k) = k1 {
                collect_expr_graphs(k, ambient, state)?;
            }
            if let Some(b) = b {
                collect_expr_graphs(b, ambient, state)?;
            }
            Ok(())
        }
        LogicalExpr::Aggregate { expr, .. } => {
            if let Some(e) = expr {
                collect_expr_graphs(e, ambient, state)?;
            }
            Ok(())
        }
        LogicalExpr::List(items) | LogicalExpr::Coalesce(items) => {
            for item in items {
                collect_expr_graphs(item, ambient, state)?;
            }
            Ok(())
        }
        LogicalExpr::Dict(entries) => {
            for (_, v) in entries {
                collect_expr_graphs(v, ambient, state)?;
            }
            Ok(())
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
            collect_expr_graphs(l, ambient, state)?;
            collect_expr_graphs(r, ambient, state)
        }
    }
}

fn check_op_rules(
    op: &Op,
    ambient: &Option<GraphKey>,
    is_multi_graph: bool,
    state: &ScopeState<'_>,
) -> Result<(), String> {
    match op {
        Op::GraphScope {
            graph,
            alias,
            op: inner,
            ..
        } => {
            // Inside a `GRAPH g { ... }` block, establish a fresh local scope rooted at `g`
            // (inheriting aliases and edge provenance from the outer scope, but computing its own
            // `graphs_in_scope` so a single-graph `GRAPH finance { ... WHERE ?p.balance > 0 }`
            // allows bare `.prop`!).
            let mut inner_state = ScopeState::new(state.params, &state.aliases);
            inner_state.edge_graphs = state.edge_graphs.clone();
            let key = inner_state.resolve_ref(graph)?;
            if let Some(a) = alias {
                inner_state.register_alias(a, &key)?;
            }
            inner_state.graphs_in_scope.insert(key.clone());
            collect_scope_info(inner, &Some(key.clone()), &mut inner_state)?;
            let inner_multi = inner_state.graphs_in_scope.len() >= 2;
            check_op_rules(inner, &Some(key), inner_multi, &inner_state)
        }
        Op::Where { op, expr } => {
            check_op_rules(op, ambient, is_multi_graph, state)?;
            // A `WHERE` inside a pattern block only sees graphs already introduced in its own
            // input `op`, its ambient graph, and `expr` itself (so a `WHERE` *before* a later
            // `OPTIONAL { GRAPH other { ... } }` stays single-graph, while a `WHERE` *after*
            // it sees both graphs).
            let mut local_state = ScopeState::new(state.params, &state.aliases);
            local_state.edge_graphs = state.edge_graphs.clone();
            if let Some(amb) = ambient {
                local_state.graphs_in_scope.insert(amb.clone());
            }
            collect_scope_info(op, ambient, &mut local_state)?;
            collect_expr_graphs(expr, ambient, &mut local_state)?;
            let local_multi = local_state.graphs_in_scope.len() >= 2;
            check_expr_rules(expr, ambient, local_multi, &local_state)
        }
        Op::Having { op, expr } => {
            check_op_rules(op, ambient, is_multi_graph, state)?;
            check_expr_rules(expr, ambient, is_multi_graph, state)
        }
        Op::Let { op, bindings } => {
            check_op_rules(op, ambient, is_multi_graph, state)?;
            let mut local_state = ScopeState::new(state.params, &state.aliases);
            local_state.edge_graphs = state.edge_graphs.clone();
            if let Some(amb) = ambient {
                local_state.graphs_in_scope.insert(amb.clone());
            }
            collect_scope_info(op, ambient, &mut local_state)?;
            for (_, e) in bindings {
                collect_expr_graphs(e, ambient, &mut local_state)?;
            }
            let local_multi = local_state.graphs_in_scope.len() >= 2;
            for (_, e) in bindings {
                check_expr_rules(e, ambient, local_multi, &local_state)?;
            }
            Ok(())
        }
        Op::OrderBy { op, items, .. } => {
            check_op_rules(op, ambient, is_multi_graph, state)?;
            for e in items {
                check_expr_rules(e, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        Op::TopK {
            op,
            items,
            distinct_exprs,
            ..
        } => {
            check_op_rules(op, ambient, is_multi_graph, state)?;
            for e in items.iter().chain(distinct_exprs.iter()) {
                check_expr_rules(e, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        Op::GroupBy {
            op,
            group_items,
            aggregates,
        } => {
            check_op_rules(op, ambient, is_multi_graph, state)?;
            for (e, _) in group_items {
                check_expr_rules(e, ambient, is_multi_graph, state)?;
            }
            for agg in aggregates {
                if let Some(e) = &agg.expr {
                    check_expr_rules(e, ambient, is_multi_graph, state)?;
                }
            }
            Ok(())
        }
        Op::Return { op, projection, .. } => {
            check_op_rules(op, ambient, is_multi_graph, state)?;
            for (e, _) in projection {
                check_expr_rules(e, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        Op::Sequence(ops) => {
            for child in ops {
                check_op_rules(child, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        Op::Optional { left, right }
        | Op::SemiJoin { left, right }
        | Op::AntiJoin { left, right } => {
            check_op_rules(left, ambient, is_multi_graph, state)?;
            check_op_rules(right, ambient, is_multi_graph, state)
        }
        Op::HashJoin {
            left,
            right,
            left_keys,
            right_keys,
        } => {
            check_op_rules(left, ambient, is_multi_graph, state)?;
            check_op_rules(right, ambient, is_multi_graph, state)?;
            for e in left_keys.iter().chain(right_keys.iter()) {
                check_expr_rules(e, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        Op::Union { branches, .. } => {
            for (b, _) in branches {
                check_op_rules(b, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        Op::Explain { op, .. } => check_op_rules(op, ambient, is_multi_graph, state),
        Op::Update { input, actions } => {
            if let Some(inp) = input {
                check_op_rules(inp, ambient, is_multi_graph, state)?;
            }
            let write_target = ambient.clone().unwrap_or(GraphKey::Default);
            for action in actions {
                match action {
                    UpdateAction::InsertNode { properties, .. }
                    | UpdateAction::InsertEdge { properties, .. } => {
                        for (_, e) in properties {
                            check_expr_rules(e, ambient, is_multi_graph, state)?;
                        }
                    }
                    UpdateAction::SetProperty { target, value, .. } => {
                        check_foreign_edge_mutation(&target.name, &write_target, state)?;
                        check_expr_rules(value, ambient, is_multi_graph, state)?;
                    }
                    UpdateAction::RemoveProperty { target, .. }
                    | UpdateAction::SetLabel { target, .. }
                    | UpdateAction::RemoveLabel { target, .. } => {
                        check_foreign_edge_mutation(&target.name, &write_target, state)?;
                    }
                    UpdateAction::Delete { targets, .. } => {
                        for t in targets {
                            if let DeleteTarget::Var(v) = t {
                                check_foreign_edge_mutation(&v.name, &write_target, state)?;
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        Op::Call { args, .. } => {
            for e in args.exprs() {
                check_expr_rules(e, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        Op::CallSubquery {
            input, subquery, ..
        } => {
            check_op_rules(input, ambient, is_multi_graph, state)?;
            validate_subquery_scope(subquery, ambient.clone(), state.params, &state.aliases)
        }
        Op::Describe { input, target, .. } => {
            if let Some(inp) = input {
                check_op_rules(inp, ambient, is_multi_graph, state)?;
            }
            match target {
                DescribeTarget::Qualified {
                    target: inner,
                    graph,
                } => {
                    let gkey = state.resolve_ref(graph)?;
                    if let DescribeTarget::Var(v) = inner.as_ref() {
                        check_edge_qualifier(&v.name, &gkey, graph, state)?;
                    }
                    Ok(())
                }
                _ if is_multi_graph => Err(format!(
                    "Ambiguous DESCRIBE target '{}' in multi-graph context ({}); qualify with '@<graph>' (e.g., 'DESCRIBE {}@<graph>')",
                    target,
                    state.format_graphs(),
                    target
                )),
                _ if state.graphs_in_scope.is_empty() && ambient.is_none() => Err(format!(
                    "No active graph in scope for DESCRIBE target '{}'; add USE <graph> or qualify with '@<graph>'",
                    target
                )),
                _ => Ok(()),
            }
        }
        Op::BasicGraphPattern(_)
        | Op::UnitTable
        | Op::ShowIndexes { .. }
        | Op::ShowTextIndexes { .. }
        | Op::ShowBm25Indexes { .. } => Ok(()),
    }
}

fn check_foreign_edge_mutation(
    var_name: &str,
    write_target: &GraphKey,
    state: &ScopeState<'_>,
) -> Result<(), String> {
    if let Some(bound_g) = state.edge_graphs.get(var_name)
        && bound_g != write_target
    {
        return Err(format!(
            "Cannot modify edge ?{var_name} bound in graph '{bound_g}' when writing to '{write_target}'"
        ));
    }
    Ok(())
}

fn check_edge_qualifier(
    var_name: &str,
    target_graph: &GraphKey,
    raw_ref: &GraphRef,
    state: &ScopeState<'_>,
) -> Result<(), String> {
    if let Some(bound_g) = state.edge_graphs.get(var_name)
        && bound_g != target_graph
    {
        return Err(format!(
            "Edge variable ?{var_name} is bound in graph '{bound_g}', not '{raw_ref}'"
        ));
    }
    Ok(())
}

fn check_expr_rules(
    expr: &LogicalExpr,
    ambient: &Option<GraphKey>,
    is_multi_graph: bool,
    state: &ScopeState<'_>,
) -> Result<(), String> {
    match expr {
        LogicalExpr::Property { var, key } => {
            if is_multi_graph {
                return Err(format!(
                    "Ambiguous property access '?{}.{key}' in multi-graph context ({}); qualify with '@<graph>' (e.g., '?{}@<graph>.{key}')",
                    var.name,
                    state.format_graphs(),
                    var.name
                ));
            }
            if state.graphs_in_scope.is_empty() && ambient.is_none() {
                return Err(format!(
                    "No active graph in scope for '?{}.{key}'; add USE <graph> or qualify with '@<graph>' (e.g., '?{}@<graph>.{key}')",
                    var.name, var.name
                ));
            }
            Ok(())
        }
        LogicalExpr::Qualified { target, graph } => {
            let gkey = state.resolve_ref(graph)?;
            if let LogicalExpr::Var(v) = target.as_ref() {
                check_edge_qualifier(&v.name, &gkey, graph, state)?;
            }
            Ok(())
        }
        LogicalExpr::QualifiedProperty { target, graph, .. } => {
            let gkey = state.resolve_ref(graph)?;
            if let LogicalExpr::Var(v) = target.as_ref() {
                check_edge_qualifier(&v.name, &gkey, graph, state)?;
            }
            Ok(())
        }
        LogicalExpr::Labels(inner) => {
            if is_multi_graph && !matches!(inner.as_ref(), LogicalExpr::Qualified { .. }) {
                return Err(format!(
                    "Ambiguous LABELS({inner}) in multi-graph context ({}); qualify the entity with '@<graph>' (e.g., 'LABELS({inner}@<graph>)')",
                    state.format_graphs()
                ));
            }
            if state.graphs_in_scope.is_empty()
                && ambient.is_none()
                && !matches!(inner.as_ref(), LogicalExpr::Qualified { .. })
            {
                return Err(format!(
                    "No active graph in scope for LABELS({inner}); add USE <graph> or qualify with '@<graph>'"
                ));
            }
            check_expr_rules(inner, ambient, is_multi_graph, state)
        }
        LogicalExpr::Properties(inner) => {
            if is_multi_graph && !matches!(inner.as_ref(), LogicalExpr::Qualified { .. }) {
                return Err(format!(
                    "Ambiguous PROPERTIES({inner}) in multi-graph context ({}); qualify the entity with '@<graph>' (e.g., 'PROPERTIES({inner}@<graph>)')",
                    state.format_graphs()
                ));
            }
            if state.graphs_in_scope.is_empty()
                && ambient.is_none()
                && !matches!(inner.as_ref(), LogicalExpr::Qualified { .. })
            {
                return Err(format!(
                    "No active graph in scope for PROPERTIES({inner}); add USE <graph> or qualify with '@<graph>'"
                ));
            }
            check_expr_rules(inner, ambient, is_multi_graph, state)
        }
        LogicalExpr::Bm25Score {
            object,
            index_name,
            query,
            k1,
            b,
        } => {
            if is_multi_graph && !matches!(object.as_ref(), LogicalExpr::Qualified { .. }) {
                return Err(format!(
                    "Ambiguous BM25_SCORE({object}, ...) in multi-graph context ({}); qualify the entity with '@<graph>' (e.g., 'BM25_SCORE({object}@<graph>, ...)')",
                    state.format_graphs()
                ));
            }
            if state.graphs_in_scope.is_empty()
                && ambient.is_none()
                && !matches!(object.as_ref(), LogicalExpr::Qualified { .. })
            {
                return Err(format!(
                    "No active graph in scope for BM25_SCORE({object}, ...); add USE <graph> or qualify with '@<graph>'"
                ));
            }
            check_expr_rules(object, ambient, is_multi_graph, state)?;
            check_expr_rules(index_name, ambient, is_multi_graph, state)?;
            check_expr_rules(query, ambient, is_multi_graph, state)?;
            if let Some(k) = k1 {
                check_expr_rules(k, ambient, is_multi_graph, state)?;
            }
            if let Some(b) = b {
                check_expr_rules(b, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        LogicalExpr::Literal(Value::Edge(eid)) => {
            if is_multi_graph {
                return Err(format!(
                    "Unqualified edge ID '_e{}' in multi-graph context ({}); qualify with '@<graph>' (e.g., '_e{}@<graph>')",
                    eid.id,
                    state.format_graphs(),
                    eid.id
                ));
            }
            Ok(())
        }
        LogicalExpr::Exists(sub_op) => check_op_rules(sub_op, ambient, is_multi_graph, state),
        LogicalExpr::Var(_) | LogicalExpr::Param(_) | LogicalExpr::Literal(_) => Ok(()),
        LogicalExpr::Len(e) | LogicalExpr::Not(e) => {
            check_expr_rules(e, ambient, is_multi_graph, state)
        }
        LogicalExpr::Str {
            expr,
            include_edges,
        } => {
            check_expr_rules(expr, ambient, is_multi_graph, state)?;
            if let Some(inc) = include_edges {
                check_expr_rules(inc, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        LogicalExpr::Normalize { expr, form } => {
            check_expr_rules(expr, ambient, is_multi_graph, state)?;
            if let Some(f) = form {
                check_expr_rules(f, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        LogicalExpr::Regex {
            text,
            pattern,
            flags,
        } => {
            check_expr_rules(text, ambient, is_multi_graph, state)?;
            check_expr_rules(pattern, ambient, is_multi_graph, state)?;
            if let Some(fl) = flags {
                check_expr_rules(fl, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        LogicalExpr::EditDistance { lhs, rhs, metric } => {
            check_expr_rules(lhs, ambient, is_multi_graph, state)?;
            check_expr_rules(rhs, ambient, is_multi_graph, state)?;
            if let Some(m) = metric {
                check_expr_rules(m, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        LogicalExpr::Aggregate { expr, .. } => {
            if let Some(e) = expr {
                check_expr_rules(e, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        LogicalExpr::List(items) | LogicalExpr::Coalesce(items) => {
            for item in items {
                check_expr_rules(item, ambient, is_multi_graph, state)?;
            }
            Ok(())
        }
        LogicalExpr::Dict(entries) => {
            for (_, v) in entries {
                check_expr_rules(v, ambient, is_multi_graph, state)?;
            }
            Ok(())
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
            check_expr_rules(l, ambient, is_multi_graph, state)?;
            check_expr_rules(r, ambient, is_multi_graph, state)
        }
    }
}

/// Result of pre-scanning a query's tokens to determine which logical graphs must be locked
/// before parsing and execution begin (eliminating catalog read/write races).
#[derive(Debug, Clone)]
pub struct ScannedGraphs {
    /// All distinct logical graph names referenced anywhere in the query (read or write).
    pub read_graphs: Vec<String>,
    /// The single logical write target graph if the statement performs mutations/DDL.
    pub write_graph: Option<String>,
    /// The top-level ambient graph (from leading `USE` or `default_graph`).
    pub ambient_graph: Option<String>,
    /// Alias -> canonical graph name mappings declared via `USE g AS a` / `GRAPH g AS a`.
    pub aliases: HashMap<String, String>,
    /// Parameter name (without `$`) -> resolved graph name mappings.
    pub param_graphs: HashMap<String, String>,
}

/// Lightweight token pre-scanner that extracts all graph names (static names, aliases, and
/// `$param` graph references) and detects whether the statement mutates its ambient graph.
///
/// Runs before acquiring [`GraphLockSet`](crate::GraphLockSet) so all subsequent catalog lookups
/// during parsing, optimization, and execution happen safely under held read/write locks.
pub fn scan_query_graphs(
    input: &str,
    params: &Params,
    default_graph: Option<&str>,
) -> Result<ScannedGraphs, String> {
    let mut lexer = Lexer::new(input);
    let tokens = lexer.tokenize()?;

    let mut read_set: BTreeSet<String> = BTreeSet::new();
    let mut aliases: HashMap<String, String> = HashMap::new();
    let mut param_graphs: HashMap<String, String> = HashMap::new();
    let mut top_use: Option<String> = None;
    let mut has_write = false;
    let mut has_bare_pattern_or_stmt = false;
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    let mut seen_union = false;

    let resolve_tok = |tok: &crate::query::parser::lexer::Token,
                       aliases: &HashMap<String, String>,
                       param_graphs: &mut HashMap<String, String>|
     -> Result<String, String> {
        match &tok.kind {
            TokenKind::Ident(name) | TokenKind::String(name) => {
                if let Some(target) = aliases.get(name) {
                    return Ok(target.clone());
                }
                if name == "default" {
                    return default_graph
                        .map(str::to_string)
                        .ok_or_else(|| "No default graph configured in workspace".to_string());
                }
                validate_graph_name(name).map_err(|e| e.to_string())?;
                Ok(name.clone())
            }
            TokenKind::Parameter(p) => {
                let val = params
                    .get(p)
                    .ok_or_else(|| format!("Missing parameter '${p}' for graph name"))?;
                let Value::String(s) = val else {
                    return Err(format!(
                        "Graph name parameter '${p}' must be a string, got {val}"
                    ));
                };
                let resolved = if s.as_ref() == "default" {
                    default_graph
                        .map(str::to_string)
                        .ok_or_else(|| "No default graph configured in workspace".to_string())?
                } else {
                    validate_graph_name(s.as_ref()).map_err(|e| e.to_string())?;
                    s.to_string()
                };
                param_graphs.insert(p.clone(), resolved.clone());
                Ok(resolved)
            }
            TokenKind::Variable(v) => Err(format!(
                "Graph variables (?{v}) are not supported; use a graph name or $param at line {}, col {}",
                tok.span.line, tok.span.col
            )),
            other => Err(format!(
                "Expected graph name or $param, found '{:?}' at line {}, col {}",
                other, tok.span.line, tok.span.col
            )),
        }
    };

    let mut i = 0;
    let mut brace_depth: usize = 0;
    // Stack tracking whether each open `{ ... }` already has an explicit graph scope (`GRAPH g {`
    // or `CALL { USE g ... }`), so bare patterns inside it don't falsely pull in `default`.
    let mut brace_scoped: Vec<bool> = Vec::new();
    let mut next_brace_is_graph = false;

    while i < tokens.len() {
        let tok = &tokens[i];
        let in_scoped_brace = brace_scoped.iter().any(|&b| b);
        match &tok.kind {
            TokenKind::LPar => paren_depth += 1,
            TokenKind::RPar => paren_depth = paren_depth.saturating_sub(1),
            TokenKind::LBrace => {
                brace_depth += 1;
                brace_scoped.push(next_brace_is_graph);
                next_brace_is_graph = false;
            }
            TokenKind::RBrace => {
                brace_depth = brace_depth.saturating_sub(1);
                brace_scoped.pop();
            }
            TokenKind::LBracket | TokenKind::DashBracket | TokenKind::LeftArrowBracket => {
                bracket_depth += 1;
            }
            TokenKind::RBracket
            | TokenKind::BracketDash
            | TokenKind::BracketRightArrow
            | TokenKind::BracketEqArrow
            | TokenKind::BracketEq => {
                bracket_depth = bracket_depth.saturating_sub(1);
            }
            TokenKind::Union => {
                if brace_depth == 0 {
                    seen_union = true;
                }
            }
            TokenKind::Insert
            | TokenKind::Set
            | TokenKind::Remove
            | TokenKind::Delete
            | TokenKind::Detach => {
                has_write = true;
            }
            TokenKind::Ident(s)
                if paren_depth == 0
                    && bracket_depth == 0
                    && (s.eq_ignore_ascii_case("CREATE")
                        || s.eq_ignore_ascii_case("DROP")
                        || s.eq_ignore_ascii_case("REINDEX")) =>
            {
                has_write = true;
            }
            TokenKind::Ident(s)
                if paren_depth == 0
                    && bracket_depth == 0
                    && (s.eq_ignore_ascii_case("USE") || s.eq_ignore_ascii_case("GRAPH")) =>
            {
                let is_use = s.eq_ignore_ascii_case("USE");
                if i + 1 < tokens.len() {
                    let gname = resolve_tok(&tokens[i + 1], &aliases, &mut param_graphs)?;
                    read_set.insert(gname.clone());
                    if is_use {
                        if brace_depth == 0 && !seen_union && top_use.is_none() {
                            top_use = Some(gname.clone());
                        } else if let Some(top) = brace_scoped.last_mut() {
                            *top = true;
                        }
                    } else {
                        next_brace_is_graph = true;
                    }
                    i += 2;
                    if i + 1 < tokens.len()
                        && tokens[i].kind == TokenKind::As
                        && let TokenKind::Ident(alias) = &tokens[i + 1].kind
                    {
                        aliases.insert(alias.clone(), gname);
                        i += 2;
                    }
                    continue;
                }
            }
            TokenKind::At => {
                if i + 1 < tokens.len() {
                    let gname = resolve_tok(&tokens[i + 1], &aliases, &mut param_graphs)?;
                    read_set.insert(gname);
                    i += 2;
                    continue;
                }
            }
            TokenKind::Match => {
                // If `MATCH` is immediately followed by `(` rather than `GRAPH`, a bare pattern
                // uses the ambient/default graph (unless already inside a scoped `GRAPH`/`CALL { USE }`).
                if !in_scoped_brace && i + 1 < tokens.len() && tokens[i + 1].kind == TokenKind::LPar
                {
                    has_bare_pattern_or_stmt = true;
                }
            }
            TokenKind::Ident(s)
                if paren_depth == 0
                    && bracket_depth == 0
                    && !in_scoped_brace
                    && (s.eq_ignore_ascii_case("SHOW")
                        || s.eq_ignore_ascii_case("DESCRIBE")
                        || (s.eq_ignore_ascii_case("CALL")
                            && tokens
                                .get(i + 1)
                                .is_none_or(|t| t.kind != TokenKind::LBrace))) =>
            {
                has_bare_pattern_or_stmt = true;
            }
            _ => {}
        }
        i += 1;
    }

    let ambient_graph = top_use.or_else(|| default_graph.map(str::to_string));
    if (has_bare_pattern_or_stmt || has_write || read_set.is_empty())
        && let Some(ref amb) = ambient_graph
    {
        read_set.insert(amb.clone());
    }

    let write_graph = if has_write {
        Some(ambient_graph.clone().ok_or_else(|| {
            "Cannot execute update without an active graph (specify USE <graph> or configure a default graph)"
                .to_string()
        })?)
    } else {
        None
    };

    Ok(ScannedGraphs {
        read_graphs: read_set.into_iter().collect(),
        write_graph,
        ambient_graph,
        aliases,
        param_graphs,
    })
}

/// Resolves a `GraphRef` to its assigned [`GraphSlot`] using canonical names, aliases, and
/// parameter bindings.
pub fn resolve_ref_to_slot(
    gref: &GraphRef,
    ref_to_slot: &HashMap<String, GraphSlot>,
    default_slot: Option<GraphSlot>,
) -> Option<GraphSlot> {
    match gref {
        GraphRef::Name(name) => {
            if let Some(&slot) = ref_to_slot.get(name) {
                Some(slot)
            } else if name == "default" {
                default_slot
            } else {
                None
            }
        }
        GraphRef::Param(p) => ref_to_slot.get(&format!("${p}")).copied(),
    }
}

/// Returns `true` if `op` runs entirely inside a single graph `target_slot` (contains no nested
/// `Op::GraphScope` targeting a different slot and no `@other` expression referencing another slot).
pub fn op_is_self_contained_in_slot(
    op: &Op,
    target_slot: GraphSlot,
    ref_to_slot: &HashMap<String, GraphSlot>,
    default_slot: Option<GraphSlot>,
) -> bool {
    match op {
        Op::GraphScope {
            graph, op: child, ..
        } => {
            resolve_ref_to_slot(graph, ref_to_slot, default_slot) == Some(target_slot)
                && op_is_self_contained_in_slot(child, target_slot, ref_to_slot, default_slot)
        }
        Op::BasicGraphPattern(_)
        | Op::UnitTable
        | Op::ShowIndexes { .. }
        | Op::ShowTextIndexes { .. }
        | Op::ShowBm25Indexes { .. } => true,
        Op::Where { op, expr } | Op::Having { op, expr } => {
            op_is_self_contained_in_slot(op, target_slot, ref_to_slot, default_slot)
                && expr_is_self_contained_in_slot(expr, target_slot, ref_to_slot, default_slot)
        }
        Op::Let { op, bindings } => {
            op_is_self_contained_in_slot(op, target_slot, ref_to_slot, default_slot)
                && bindings.iter().all(|(_, e)| {
                    expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                })
        }
        Op::OrderBy { op, items, .. } => {
            op_is_self_contained_in_slot(op, target_slot, ref_to_slot, default_slot)
                && items.iter().all(|e| {
                    expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                })
        }
        Op::TopK {
            op,
            items,
            distinct_exprs,
            ..
        } => {
            op_is_self_contained_in_slot(op, target_slot, ref_to_slot, default_slot)
                && items.iter().chain(distinct_exprs.iter()).all(|e| {
                    expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                })
        }
        Op::GroupBy {
            op,
            group_items,
            aggregates,
        } => {
            op_is_self_contained_in_slot(op, target_slot, ref_to_slot, default_slot)
                && group_items.iter().all(|(e, _)| {
                    expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                })
                && aggregates.iter().all(|a| {
                    a.expr.as_ref().is_none_or(|e| {
                        expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                    })
                })
        }
        Op::Return { op, projection, .. } => {
            op_is_self_contained_in_slot(op, target_slot, ref_to_slot, default_slot)
                && projection.iter().all(|(e, _)| {
                    expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                })
        }
        Op::Sequence(ops) => ops
            .iter()
            .all(|c| op_is_self_contained_in_slot(c, target_slot, ref_to_slot, default_slot)),
        Op::Optional { left, right }
        | Op::SemiJoin { left, right }
        | Op::AntiJoin { left, right } => {
            op_is_self_contained_in_slot(left, target_slot, ref_to_slot, default_slot)
                && op_is_self_contained_in_slot(right, target_slot, ref_to_slot, default_slot)
        }
        Op::HashJoin {
            left,
            right,
            left_keys,
            right_keys,
        } => {
            op_is_self_contained_in_slot(left, target_slot, ref_to_slot, default_slot)
                && op_is_self_contained_in_slot(right, target_slot, ref_to_slot, default_slot)
                && left_keys.iter().chain(right_keys.iter()).all(|e| {
                    expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                })
        }
        Op::Union { branches, .. } => branches
            .iter()
            .all(|(b, _)| op_is_self_contained_in_slot(b, target_slot, ref_to_slot, default_slot)),
        Op::Explain { op, .. } => {
            op_is_self_contained_in_slot(op, target_slot, ref_to_slot, default_slot)
        }
        Op::Update { .. } => false,
        Op::Call { args, .. } => args
            .exprs()
            .all(|e| expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)),
        Op::CallSubquery {
            input, subquery, ..
        } => {
            op_is_self_contained_in_slot(input, target_slot, ref_to_slot, default_slot)
                && op_is_self_contained_in_slot(subquery, target_slot, ref_to_slot, default_slot)
        }
        Op::Describe { input, target, .. } => {
            input.as_deref().is_none_or(|c| {
                op_is_self_contained_in_slot(c, target_slot, ref_to_slot, default_slot)
            }) && match target {
                DescribeTarget::Qualified { graph, .. } => {
                    resolve_ref_to_slot(graph, ref_to_slot, default_slot) == Some(target_slot)
                }
                _ => true,
            }
        }
    }
}

fn expr_is_self_contained_in_slot(
    expr: &LogicalExpr,
    target_slot: GraphSlot,
    ref_to_slot: &HashMap<String, GraphSlot>,
    default_slot: Option<GraphSlot>,
) -> bool {
    match expr {
        LogicalExpr::Qualified { target, graph }
        | LogicalExpr::QualifiedProperty { target, graph, .. } => {
            resolve_ref_to_slot(graph, ref_to_slot, default_slot) == Some(target_slot)
                && expr_is_self_contained_in_slot(target, target_slot, ref_to_slot, default_slot)
        }
        LogicalExpr::Exists(sub_op) => {
            op_is_self_contained_in_slot(sub_op, target_slot, ref_to_slot, default_slot)
        }
        LogicalExpr::Var(_)
        | LogicalExpr::Param(_)
        | LogicalExpr::Property { .. }
        | LogicalExpr::Literal(_) => true,
        LogicalExpr::Labels(e)
        | LogicalExpr::Properties(e)
        | LogicalExpr::Len(e)
        | LogicalExpr::Not(e) => {
            expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
        }
        LogicalExpr::Str {
            expr,
            include_edges,
        } => {
            expr_is_self_contained_in_slot(expr, target_slot, ref_to_slot, default_slot)
                && include_edges.as_deref().is_none_or(|e| {
                    expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                })
        }
        LogicalExpr::Normalize { expr, form } => {
            expr_is_self_contained_in_slot(expr, target_slot, ref_to_slot, default_slot)
                && form.as_deref().is_none_or(|e| {
                    expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                })
        }
        LogicalExpr::Regex {
            text,
            pattern,
            flags,
        } => {
            expr_is_self_contained_in_slot(text, target_slot, ref_to_slot, default_slot)
                && expr_is_self_contained_in_slot(pattern, target_slot, ref_to_slot, default_slot)
                && flags.as_deref().is_none_or(|e| {
                    expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                })
        }
        LogicalExpr::EditDistance { lhs, rhs, metric } => {
            expr_is_self_contained_in_slot(lhs, target_slot, ref_to_slot, default_slot)
                && expr_is_self_contained_in_slot(rhs, target_slot, ref_to_slot, default_slot)
                && metric.as_deref().is_none_or(|e| {
                    expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                })
        }
        LogicalExpr::Bm25Score {
            object,
            index_name,
            query,
            k1,
            b,
        } => {
            expr_is_self_contained_in_slot(object, target_slot, ref_to_slot, default_slot)
                && expr_is_self_contained_in_slot(
                    index_name,
                    target_slot,
                    ref_to_slot,
                    default_slot,
                )
                && expr_is_self_contained_in_slot(query, target_slot, ref_to_slot, default_slot)
                && k1.as_deref().is_none_or(|e| {
                    expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                })
                && b.as_deref().is_none_or(|e| {
                    expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
                })
        }
        LogicalExpr::Aggregate { expr, .. } => expr.as_deref().is_none_or(|e| {
            expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
        }),
        LogicalExpr::List(items) | LogicalExpr::Coalesce(items) => items
            .iter()
            .all(|e| expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)),
        LogicalExpr::Dict(entries) => entries.iter().all(|(_, e)| {
            expr_is_self_contained_in_slot(e, target_slot, ref_to_slot, default_slot)
        }),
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
            expr_is_self_contained_in_slot(l, target_slot, ref_to_slot, default_slot)
                && expr_is_self_contained_in_slot(r, target_slot, ref_to_slot, default_slot)
        }
    }
}
