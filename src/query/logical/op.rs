use std::collections::HashSet;
use std::fmt;

use crate::query::logical::expr::{AggregateKind, DerivedExpr, LogicalExpr};
use crate::query::logical::pattern::OpBasicGraphPattern;
use crate::query::logical::update::UpdateAction;
use crate::query::var::{Var, VarManager};

/// Section selector in a `DESCRIBE` query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DescribeFlagKind {
    Labels,
    Properties,
    Outgoing,
    Incoming,
}

impl DescribeFlagKind {
    pub fn col_name(self) -> &'static str {
        match self {
            Self::Labels => "labels",
            Self::Properties => "properties",
            Self::Outgoing => "outgoing",
            Self::Incoming => "incoming",
        }
    }
}

impl fmt::Display for DescribeFlagKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Labels => write!(f, "LABELS"),
            Self::Properties => write!(f, "PROPERTIES"),
            Self::Outgoing => write!(f, "OUTGOING"),
            Self::Incoming => write!(f, "INCOMING"),
        }
    }
}

/// Single `describeFlag` clause: `(LABELS | PROPERTIES | OUTGOING | INCOMING) [LIMIT n]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DescribeFlag {
    pub kind: DescribeFlagKind,
    pub limit: Option<u64>,
}

impl fmt::Display for DescribeFlag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.limit {
            Some(lim) => write!(f, "{} LIMIT {}", self.kind, lim),
            None => write!(f, "{}", self.kind),
        }
    }
}

/// Target entity referenced by `DESCRIBE ... <target>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DescribeTarget {
    /// String node name (bare identifier `N1` or quoted `"My Node"`).
    NamedNode(String),
    /// `uint64` node name (`_n<u64>`).
    UintNode(u64),
    /// Hex node name (`0x...`).
    HexNode(String),
    /// UUID node name (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`).
    UuidNode(String),
    /// Fixed edge identifier (`_e<u64>`).
    Edge(u64),
    /// Variable bound by a preceding query pipeline (e.g. `MATCH (?x) DESCRIBE ?x`).
    Var(Var),
}

impl fmt::Display for DescribeTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NamedNode(name) => write!(f, "{}", name),
            Self::UintNode(id) => write!(f, "_n{}", id),
            Self::HexNode(hex) => write!(f, "{}", hex),
            Self::UuidNode(uuid) => write!(f, "{}", uuid),
            Self::Edge(id) => write!(f, "_e{}", id),
            Self::Var(v) => write!(f, "{}", v),
        }
    }
}

/// Logical aggregate specification attached to `Op::GroupBy`.
#[derive(Debug, Clone, PartialEq)]
pub struct AggregateSpec {
    pub kind: AggregateKind,
    pub expr: Option<LogicalExpr>,
    pub distinct: bool,
    pub target_var: Var,
}

/// Supported built-in MQL procedures invoked via `CALL <name>(...) YIELD ...`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProcedureKind {
    TextSearch,
    Bm25Search,
    HybridSearch,
}

impl fmt::Display for ProcedureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TextSearch => write!(f, "TEXT_SEARCH"),
            Self::Bm25Search => write!(f, "BM25_SEARCH"),
            Self::HybridSearch => write!(f, "HYBRID_SEARCH"),
        }
    }
}

/// Arguments for `CALL HYBRID_SEARCH(...)`, boxed inside [`ProcedureCall`] to keep the enum small.
#[derive(Debug, Clone, PartialEq)]
pub struct HybridSearchCall {
    pub sparse_index: LogicalExpr,
    pub sparse_query: LogicalExpr,
    pub sparse_k1: Option<LogicalExpr>,
    pub sparse_b: Option<LogicalExpr>,
    pub dense_property: LogicalExpr,
    pub dense_query: LogicalExpr,
    pub dense_metric: Option<LogicalExpr>,
    pub fusion: Option<LogicalExpr>,
    pub alpha: Option<LogicalExpr>,
    pub rrf_k: Option<LogicalExpr>,
    pub oversample: Option<LogicalExpr>,
    pub limit: Option<LogicalExpr>,
    pub labels: Vec<LogicalExpr>,
}

/// Arguments for `CALL BM25_SEARCH(...)`, boxed inside [`ProcedureCall`] to keep the enum small.
#[derive(Debug, Clone, PartialEq)]
pub struct Bm25SearchCall {
    pub index_name: LogicalExpr,
    pub query: LogicalExpr,
    pub limit: Option<LogicalExpr>,
    pub k1: Option<LogicalExpr>,
    pub b: Option<LogicalExpr>,
    pub labels: Vec<LogicalExpr>,
}

/// Typed logical arguments for built-in MQL `CALL` procedures.
#[derive(Debug, Clone, PartialEq)]
pub enum ProcedureCall {
    TextSearch {
        args: Vec<LogicalExpr>,
    },
    Bm25Search(Box<Bm25SearchCall>),
    HybridSearch(Box<HybridSearchCall>),
}

impl ProcedureCall {
    pub fn kind(&self) -> ProcedureKind {
        match self {
            Self::TextSearch { .. } => ProcedureKind::TextSearch,
            Self::Bm25Search(_) => ProcedureKind::Bm25Search,
            Self::HybridSearch(_) => ProcedureKind::HybridSearch,
        }
    }

    pub fn visit_exprs(&self, f: &mut impl FnMut(&LogicalExpr)) {
        match self {
            Self::TextSearch { args } => {
                for arg in args {
                    f(arg);
                }
            }
            Self::Bm25Search(args) => {
                f(&args.index_name);
                f(&args.query);
                if let Some(e) = &args.limit {
                    f(e);
                }
                if let Some(e) = &args.k1 {
                    f(e);
                }
                if let Some(e) = &args.b {
                    f(e);
                }
                for e in &args.labels {
                    f(e);
                }
            }
            Self::HybridSearch(args) => {
                f(&args.sparse_index);
                f(&args.sparse_query);
                if let Some(e) = &args.sparse_k1 {
                    f(e);
                }
                if let Some(e) = &args.sparse_b {
                    f(e);
                }
                f(&args.dense_property);
                f(&args.dense_query);
                if let Some(e) = &args.dense_metric {
                    f(e);
                }
                if let Some(e) = &args.fusion {
                    f(e);
                }
                if let Some(e) = &args.alpha {
                    f(e);
                }
                if let Some(e) = &args.rrf_k {
                    f(e);
                }
                if let Some(e) = &args.oversample {
                    f(e);
                }
                if let Some(e) = &args.limit {
                    f(e);
                }
                for e in &args.labels {
                    f(e);
                }
            }
        }
    }

    pub fn visit_exprs_mut(&mut self, f: &mut impl FnMut(&mut LogicalExpr)) {
        match self {
            Self::TextSearch { args } => {
                for arg in args {
                    f(arg);
                }
            }
            Self::Bm25Search(args) => {
                f(&mut args.index_name);
                f(&mut args.query);
                if let Some(e) = &mut args.limit {
                    f(e);
                }
                if let Some(e) = &mut args.k1 {
                    f(e);
                }
                if let Some(e) = &mut args.b {
                    f(e);
                }
                for e in &mut args.labels {
                    f(e);
                }
            }
            Self::HybridSearch(args) => {
                f(&mut args.sparse_index);
                f(&mut args.sparse_query);
                if let Some(e) = &mut args.sparse_k1 {
                    f(e);
                }
                if let Some(e) = &mut args.sparse_b {
                    f(e);
                }
                f(&mut args.dense_property);
                f(&mut args.dense_query);
                if let Some(e) = &mut args.dense_metric {
                    f(e);
                }
                if let Some(e) = &mut args.fusion {
                    f(e);
                }
                if let Some(e) = &mut args.alpha {
                    f(e);
                }
                if let Some(e) = &mut args.rrf_k {
                    f(e);
                }
                if let Some(e) = &mut args.oversample {
                    f(e);
                }
                if let Some(e) = &mut args.limit {
                    f(e);
                }
                for e in &mut args.labels {
                    f(e);
                }
            }
        }
    }
}

/// Logical query operator corresponding to the C++ MQL `Op` AST interface.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    BasicGraphPattern(OpBasicGraphPattern),
    Where {
        op: Box<Op>,
        expr: LogicalExpr,
    },
    Having {
        op: Box<Op>,
        expr: LogicalExpr,
    },
    Let {
        op: Box<Op>,
        bindings: Vec<(Var, LogicalExpr)>,
    },
    OrderBy {
        op: Box<Op>,
        items: Vec<LogicalExpr>,
        ascending: Vec<bool>,
    },
    GroupBy {
        op: Box<Op>,
        group_items: Vec<(LogicalExpr, Var)>,
        aggregates: Vec<AggregateSpec>,
    },
    TopK {
        op: Box<Op>,
        items: Vec<LogicalExpr>,
        ascending: Vec<bool>,
        limit: u64,
        offset: u64,
        /// When non-empty, deduplicates rows by these projected expressions inside `TopK`
        /// (valid when `ORDER BY` depends solely on projected expressions of `RETURN DISTINCT`).
        distinct_exprs: Vec<LogicalExpr>,
    },
    Return {
        op: Box<Op>,
        projection: Vec<(LogicalExpr, Var)>,
        distinct: bool,
        limit: Option<u64>,
        offset: Option<u64>,
    },
    Sequence(Vec<Op>),
    Optional {
        left: Box<Op>,
        right: Box<Op>,
    },
    SemiJoin {
        left: Box<Op>,
        right: Box<Op>,
    },
    AntiJoin {
        left: Box<Op>,
        right: Box<Op>,
    },
    HashJoin {
        left: Box<Op>,
        right: Box<Op>,
        left_keys: Vec<LogicalExpr>,
        right_keys: Vec<LogicalExpr>,
    },
    Union {
        branches: Vec<(Op, Vec<Var>)>,
        out_vars: Vec<Var>,
        headers: Vec<String>,
        all: bool,
    },
    UnitTable,
    Explain {
        op: Box<Op>,
        analyze: bool,
    },
    Update {
        input: Option<Box<Op>>,
        actions: Vec<UpdateAction>,
    },
    Call {
        call: ProcedureCall,
        /// Pairs of `(canonical_output_name, target_var)`, e.g. `("object", ?object)`.
        yield_vars: Vec<(String, Var)>,
    },
    ShowIndexes {
        out_vars: Vec<Var>,
        headers: Vec<String>,
    },
    ShowTextIndexes {
        out_vars: Vec<Var>,
        headers: Vec<String>,
    },
    ShowBm25Indexes {
        out_vars: Vec<Var>,
        headers: Vec<String>,
    },
    Describe {
        input: Option<Box<Op>>,
        target: DescribeTarget,
        flags: Vec<DescribeFlag>,
        out_vars: Vec<Var>,
        headers: Vec<String>,
        limit: Option<u64>,
        offset: Option<u64>,
    },
}

impl Op {
    pub fn bgp(bgp: OpBasicGraphPattern) -> Self {
        Self::BasicGraphPattern(bgp)
    }

    pub fn unit_table() -> Self {
        Self::UnitTable
    }

    pub fn explain(op: Self, analyze: bool) -> Self {
        Self::Explain {
            op: Box::new(op),
            analyze,
        }
    }

    pub fn update(input: Option<Self>, actions: Vec<UpdateAction>) -> Self {
        Self::Update {
            input: input.map(Box::new),
            actions,
        }
    }

    pub fn optional(self, right: Self) -> Self {
        Self::Optional {
            left: Box::new(self),
            right: Box::new(right),
        }
    }

    pub fn semi_join(self, right: Self) -> Self {
        Self::SemiJoin {
            left: Box::new(self),
            right: Box::new(right),
        }
    }

    pub fn anti_join(self, right: Self) -> Self {
        Self::AntiJoin {
            left: Box::new(self),
            right: Box::new(right),
        }
    }

    pub fn r#where(self, expr: LogicalExpr) -> Self {
        Self::Where {
            op: Box::new(self),
            expr,
        }
    }

    pub fn having(self, expr: LogicalExpr) -> Self {
        Self::Having {
            op: Box::new(self),
            expr,
        }
    }

    pub fn let_bindings(self, bindings: Vec<(Var, LogicalExpr)>) -> Self {
        Self::Let {
            op: Box::new(self),
            bindings,
        }
    }

    pub fn order_by(self, items: Vec<(LogicalExpr, bool)>) -> Self {
        let mut exprs = Vec::with_capacity(items.len());
        let mut asc = Vec::with_capacity(items.len());
        for (e, a) in items {
            exprs.push(e);
            asc.push(a);
        }
        Self::OrderBy {
            op: Box::new(self),
            items: exprs,
            ascending: asc,
        }
    }

    pub fn r#return(
        self,
        projection: Vec<(LogicalExpr, Var)>,
        distinct: bool,
        limit: Option<u64>,
        offset: Option<u64>,
    ) -> Self {
        Self::Return {
            op: Box::new(self),
            projection,
            distinct,
            limit,
            offset,
        }
    }

    pub fn sequence(self, next: Op) -> Self {
        match self {
            Self::Sequence(mut list) => {
                list.push(next);
                Self::Sequence(list)
            }
            other => Self::Sequence(vec![other, next]),
        }
    }

    /// Recursively collects all variables bound by this logical plan.
    pub fn get_all_vars(&self) -> HashSet<Var> {
        let mut vars = HashSet::new();
        self.collect_vars(&mut vars);
        vars
    }

    /// Recursively collects all variables bound OR referenced in expressions in this logical plan.
    pub fn get_referenced_vars(&self) -> HashSet<Var> {
        let mut vars = HashSet::new();
        self.collect_referenced_vars(&mut vars);
        vars
    }

    /// Synchronizes every embedded `Var` copy in this logical plan with its final canonical
    /// definition in `var_mgr` (needed when an expression creates a variable as `Unassigned`
    /// before a later `MATCH` upgrades its `VarType` and `binding_id_pos`).
    pub fn refresh_vars(&mut self, var_mgr: &VarManager) {
        match self {
            Self::BasicGraphPattern(bgp) => bgp.refresh_vars(var_mgr),
            Self::Where { op, expr } | Self::Having { op, expr } => {
                op.refresh_vars(var_mgr);
                expr.refresh_vars(var_mgr);
            }
            Self::Let { op, bindings } => {
                op.refresh_vars(var_mgr);
                for (v, expr) in bindings {
                    var_mgr.refresh_var(v);
                    expr.refresh_vars(var_mgr);
                }
            }
            Self::OrderBy { op, items, .. } => {
                op.refresh_vars(var_mgr);
                for item in items {
                    item.refresh_vars(var_mgr);
                }
            }
            Self::TopK {
                op,
                items,
                distinct_exprs,
                ..
            } => {
                op.refresh_vars(var_mgr);
                for item in items {
                    item.refresh_vars(var_mgr);
                }
                for expr in distinct_exprs {
                    expr.refresh_vars(var_mgr);
                }
            }
            Self::GroupBy {
                op,
                group_items,
                aggregates,
            } => {
                op.refresh_vars(var_mgr);
                for (expr, v) in group_items {
                    expr.refresh_vars(var_mgr);
                    var_mgr.refresh_var(v);
                }
                for agg in aggregates {
                    if let Some(expr) = &mut agg.expr {
                        expr.refresh_vars(var_mgr);
                    }
                    var_mgr.refresh_var(&mut agg.target_var);
                }
            }
            Self::Return { op, projection, .. } => {
                op.refresh_vars(var_mgr);
                for (expr, v) in projection {
                    expr.refresh_vars(var_mgr);
                    var_mgr.refresh_var(v);
                }
            }
            Self::Sequence(ops) => {
                for op in ops {
                    op.refresh_vars(var_mgr);
                }
            }
            Self::Optional { left, right }
            | Self::SemiJoin { left, right }
            | Self::AntiJoin { left, right } => {
                left.refresh_vars(var_mgr);
                right.refresh_vars(var_mgr);
            }
            Self::HashJoin {
                left,
                right,
                left_keys,
                right_keys,
            } => {
                left.refresh_vars(var_mgr);
                right.refresh_vars(var_mgr);
                for k in left_keys.iter_mut().chain(right_keys.iter_mut()) {
                    k.refresh_vars(var_mgr);
                }
            }
            Self::Union {
                branches, out_vars, ..
            } => {
                for (op, vars) in branches {
                    op.refresh_vars(var_mgr);
                    for v in vars {
                        var_mgr.refresh_var(v);
                    }
                }
                for v in out_vars {
                    var_mgr.refresh_var(v);
                }
            }
            Self::Explain { op, .. } => op.refresh_vars(var_mgr),
            Self::Update { input, actions } => {
                if let Some(op) = input {
                    op.refresh_vars(var_mgr);
                }
                for action in actions {
                    action.refresh_vars(var_mgr);
                }
            }
            Self::Call { call, yield_vars } => {
                call.visit_exprs_mut(&mut |arg| arg.refresh_vars(var_mgr));
                for (_, v) in yield_vars {
                    var_mgr.refresh_var(v);
                }
            }
            Self::ShowIndexes { out_vars, .. }
            | Self::ShowTextIndexes { out_vars, .. }
            | Self::ShowBm25Indexes { out_vars, .. } => {
                for v in out_vars {
                    var_mgr.refresh_var(v);
                }
            }
            Self::Describe {
                input,
                target,
                out_vars,
                ..
            } => {
                if let Some(child) = input {
                    child.refresh_vars(var_mgr);
                }
                if let DescribeTarget::Var(v) = target {
                    var_mgr.refresh_var(v);
                }
                for v in out_vars {
                    var_mgr.refresh_var(v);
                }
            }
            Self::UnitTable => {}
        }
    }

    /// Recursively collects all unique `(var, key)` property accesses in traversal order.
    pub fn get_all_properties(&self) -> Vec<(Var, String)> {
        let mut props = Vec::new();
        self.collect_properties(&mut props);
        props
    }

    /// Recursively collects all unique derived expressions (properties and `LABELS(?var)`) in traversal order.
    pub fn get_all_derived_exprs(&self) -> Vec<DerivedExpr> {
        let mut derived = Vec::new();
        self.collect_derived_exprs(&mut derived);
        derived
    }

    /// Recursively collects all unique `$param` names referenced in expressions in traversal order.
    pub fn get_all_params(&self) -> Vec<String> {
        let mut params = Vec::new();
        self.collect_params(&mut params);
        params
    }

    pub(crate) fn collect_params(&self, out: &mut Vec<String>) {
        match self {
            Self::BasicGraphPattern(_) | Self::UnitTable => {}
            Self::Where { op, expr } | Self::Having { op, expr } => {
                op.collect_params(out);
                expr.collect_params(out);
            }
            Self::Let { op, bindings } => {
                op.collect_params(out);
                for (_, expr) in bindings {
                    expr.collect_params(out);
                }
            }
            Self::TopK {
                op,
                items,
                distinct_exprs,
                ..
            } => {
                op.collect_params(out);
                for item in items {
                    item.collect_params(out);
                }
                for expr in distinct_exprs {
                    expr.collect_params(out);
                }
            }
            Self::OrderBy { op, items, .. } => {
                op.collect_params(out);
                for item in items {
                    item.collect_params(out);
                }
            }
            Self::GroupBy {
                op,
                group_items,
                aggregates,
            } => {
                op.collect_params(out);
                for (expr, _) in group_items {
                    expr.collect_params(out);
                }
                for agg in aggregates {
                    if let Some(expr) = &agg.expr {
                        expr.collect_params(out);
                    }
                }
            }
            Self::Return { op, projection, .. } => {
                op.collect_params(out);
                for (expr, _) in projection {
                    expr.collect_params(out);
                }
            }
            Self::Sequence(ops) => {
                for op in ops {
                    op.collect_params(out);
                }
            }
            Self::Optional { left, right }
            | Self::SemiJoin { left, right }
            | Self::AntiJoin { left, right } => {
                left.collect_params(out);
                right.collect_params(out);
            }
            Self::HashJoin {
                left,
                right,
                left_keys,
                right_keys,
            } => {
                left.collect_params(out);
                right.collect_params(out);
                for k in left_keys.iter().chain(right_keys.iter()) {
                    k.collect_params(out);
                }
            }
            Self::Union { branches, .. } => {
                for (op, _) in branches {
                    op.collect_params(out);
                }
            }
            Self::Explain { op, .. } => {
                op.collect_params(out);
            }
            Self::Update { input, actions } => {
                if let Some(op) = input {
                    op.collect_params(out);
                }
                for action in actions {
                    action.collect_params(out);
                }
            }
            Self::Call { call, .. } => {
                call.visit_exprs(&mut |arg| arg.collect_params(out));
            }
            Self::ShowIndexes { .. }
            | Self::ShowTextIndexes { .. }
            | Self::ShowBm25Indexes { .. } => {}
            Self::Describe { input, .. } => {
                if let Some(child) = input {
                    child.collect_params(out);
                }
            }
        }
    }

    fn collect_derived_exprs(&self, out: &mut Vec<DerivedExpr>) {
        match self {
            Self::BasicGraphPattern(_) | Self::UnitTable => {}
            Self::Where { op, expr } | Self::Having { op, expr } => {
                op.collect_derived_exprs(out);
                expr.collect_derived_exprs(out);
            }
            Self::Let { op, bindings } => {
                op.collect_derived_exprs(out);
                for (_, expr) in bindings {
                    expr.collect_derived_exprs(out);
                }
            }
            Self::TopK {
                op,
                items,
                distinct_exprs,
                ..
            } => {
                op.collect_derived_exprs(out);
                for item in items {
                    item.collect_derived_exprs(out);
                }
                for expr in distinct_exprs {
                    expr.collect_derived_exprs(out);
                }
            }
            Self::OrderBy { op, items, .. } => {
                op.collect_derived_exprs(out);
                for item in items {
                    item.collect_derived_exprs(out);
                }
            }
            Self::GroupBy {
                op,
                group_items,
                aggregates,
            } => {
                op.collect_derived_exprs(out);
                for (expr, _) in group_items {
                    expr.collect_derived_exprs(out);
                }
                for agg in aggregates {
                    if let Some(expr) = &agg.expr {
                        expr.collect_derived_exprs(out);
                    }
                }
            }
            Self::Return { op, projection, .. } => {
                op.collect_derived_exprs(out);
                for (expr, _) in projection {
                    expr.collect_derived_exprs(out);
                }
            }
            Self::Sequence(ops) => {
                for op in ops {
                    op.collect_derived_exprs(out);
                }
            }
            Self::Optional { left, right } => {
                left.collect_derived_exprs(out);
                right.collect_derived_exprs(out);
            }
            Self::HashJoin {
                left,
                right,
                left_keys,
                right_keys,
            } => {
                left.collect_derived_exprs(out);
                right.collect_derived_exprs(out);
                for k in left_keys.iter().chain(right_keys.iter()) {
                    k.collect_derived_exprs(out);
                }
            }
            Self::SemiJoin { left, .. } | Self::AntiJoin { left, .. } => {
                left.collect_derived_exprs(out);
            }
            Self::Union { .. } => {}
            Self::Explain { op, .. } => {
                op.collect_derived_exprs(out);
            }
            Self::Update { input, .. } => {
                if let Some(op) = input {
                    op.collect_derived_exprs(out);
                }
            }
            Self::Call { call, .. } => {
                call.visit_exprs(&mut |arg| arg.collect_derived_exprs(out));
            }
            Self::ShowIndexes { .. }
            | Self::ShowTextIndexes { .. }
            | Self::ShowBm25Indexes { .. } => {}
            Self::Describe { input, .. } => {
                if let Some(child) = input {
                    child.collect_derived_exprs(out);
                }
            }
        }
    }

    pub(crate) fn collect_properties(&self, out: &mut Vec<(Var, String)>) {
        match self {
            Self::BasicGraphPattern(_) | Self::UnitTable => {}
            Self::Where { op, expr } | Self::Having { op, expr } => {
                op.collect_properties(out);
                expr.collect_properties(out);
            }
            Self::Let { op, bindings } => {
                op.collect_properties(out);
                for (_, expr) in bindings {
                    expr.collect_properties(out);
                }
            }
            Self::TopK {
                op,
                items,
                distinct_exprs,
                ..
            } => {
                op.collect_properties(out);
                for item in items {
                    item.collect_properties(out);
                }
                for expr in distinct_exprs {
                    expr.collect_properties(out);
                }
            }
            Self::OrderBy { op, items, .. } => {
                op.collect_properties(out);
                for item in items {
                    item.collect_properties(out);
                }
            }
            Self::GroupBy {
                op,
                group_items,
                aggregates,
            } => {
                op.collect_properties(out);
                for (expr, _) in group_items {
                    expr.collect_properties(out);
                }
                for agg in aggregates {
                    if let Some(expr) = &agg.expr {
                        expr.collect_properties(out);
                    }
                }
            }
            Self::Return { op, projection, .. } => {
                op.collect_properties(out);
                for (expr, _) in projection {
                    expr.collect_properties(out);
                }
            }
            Self::Sequence(ops) => {
                for op in ops {
                    op.collect_properties(out);
                }
            }
            Self::Optional { left, right }
            | Self::SemiJoin { left, right }
            | Self::AntiJoin { left, right } => {
                left.collect_properties(out);
                right.collect_properties(out);
            }
            Self::HashJoin {
                left,
                right,
                left_keys,
                right_keys,
            } => {
                left.collect_properties(out);
                right.collect_properties(out);
                for k in left_keys.iter().chain(right_keys.iter()) {
                    k.collect_properties(out);
                }
            }
            Self::Union { branches, .. } => {
                for (op, _) in branches {
                    op.collect_properties(out);
                }
            }
            Self::Explain { op, .. } => {
                op.collect_properties(out);
            }
            Self::Update { input, actions } => {
                if let Some(op) = input {
                    op.collect_properties(out);
                }
                for action in actions {
                    action.collect_properties(out);
                }
            }
            Self::Call { call, .. } => {
                call.visit_exprs(&mut |arg| arg.collect_properties(out));
            }
            Self::ShowIndexes { .. }
            | Self::ShowTextIndexes { .. }
            | Self::ShowBm25Indexes { .. } => {}
            Self::Describe { input, .. } => {
                if let Some(child) = input {
                    child.collect_properties(out);
                }
            }
        }
    }

    fn collect_vars(&self, out: &mut HashSet<Var>) {
        match self {
            Self::BasicGraphPattern(bgp) => {
                for nl in &bgp.node_labels {
                    if let Some(v) = nl.node.get_var() {
                        out.insert(v.clone());
                    }
                    if let Some(v) = nl.label.get_var() {
                        out.insert(v.clone());
                    }
                }
                for edge in &bgp.edges {
                    if let Some(v) = edge.from.get_var() {
                        out.insert(v.clone());
                    }
                    if let Some(v) = edge.to.get_var() {
                        out.insert(v.clone());
                    }
                    if let Some(v) = edge.label.get_var() {
                        out.insert(v.clone());
                    }
                    if let Some(v) = edge.edge.get_var() {
                        out.insert(v.clone());
                    }
                }
                for np in &bgp.node_properties {
                    if let Some(v) = np.node.get_var() {
                        out.insert(v.clone());
                    }
                }
                for ep in &bgp.edge_properties {
                    if let Some(v) = ep.edge.get_var() {
                        out.insert(v.clone());
                    }
                }
                for npr in &bgp.node_property_ranges {
                    if let Some(v) = npr.node.get_var() {
                        out.insert(v.clone());
                    }
                }
                for epr in &bgp.edge_property_ranges {
                    if let Some(v) = epr.edge.get_var() {
                        out.insert(v.clone());
                    }
                }
                for path in &bgp.paths {
                    if let Some(v) = path.from.get_var() {
                        out.insert(v.clone());
                    }
                    if let Some(v) = path.to.get_var() {
                        out.insert(v.clone());
                    }
                    if let Some(v) = &path.path_var {
                        out.insert(v.clone());
                    }
                }
                for dv in &bgp.disjoint_vars {
                    out.insert(dv.clone());
                }
            }
            Self::Where { op, .. } | Self::Having { op, .. } => {
                op.collect_vars(out);
            }
            Self::Let { op, bindings } => {
                op.collect_vars(out);
                for (v, _) in bindings {
                    out.insert(v.clone());
                }
            }
            Self::OrderBy { op, .. } | Self::TopK { op, .. } => {
                op.collect_vars(out);
            }
            Self::GroupBy {
                op,
                group_items,
                aggregates,
            } => {
                op.collect_vars(out);
                for (_, v) in group_items {
                    out.insert(v.clone());
                }
                for agg in aggregates {
                    out.insert(agg.target_var.clone());
                }
            }
            Self::Return { op, projection, .. } => {
                op.collect_vars(out);
                for (_, v) in projection {
                    out.insert(v.clone());
                }
            }
            Self::Sequence(ops) => {
                for op in ops {
                    op.collect_vars(out);
                }
            }
            Self::Optional { left, right }
            | Self::HashJoin { left, right, .. } => {
                left.collect_vars(out);
                right.collect_vars(out);
            }
            Self::SemiJoin { left, .. } | Self::AntiJoin { left, .. } => {
                left.collect_vars(out);
            }
            Self::Union { out_vars, .. } => {
                for v in out_vars {
                    out.insert(v.clone());
                }
            }
            Self::Explain { op, .. } => {
                op.collect_vars(out);
            }
            Self::Update { input, .. } => {
                if let Some(op) = input {
                    op.collect_vars(out);
                }
            }
            Self::Call { yield_vars, .. } => {
                for (_, v) in yield_vars {
                    out.insert(v.clone());
                }
            }
            Self::ShowIndexes { out_vars, .. }
            | Self::ShowTextIndexes { out_vars, .. }
            | Self::ShowBm25Indexes { out_vars, .. } => {
                for v in out_vars {
                    out.insert(v.clone());
                }
            }
            Self::Describe {
                input,
                target,
                out_vars,
                ..
            } => {
                if let Some(child) = input {
                    child.collect_vars(out);
                }
                if let DescribeTarget::Var(v) = target {
                    out.insert(v.clone());
                }
                for v in out_vars {
                    out.insert(v.clone());
                }
            }
            Self::UnitTable => {}
        }
    }

    pub(crate) fn collect_referenced_vars(&self, out: &mut HashSet<Var>) {
        match self {
            Self::BasicGraphPattern(_) => self.collect_vars(out),
            Self::Where { op, expr } | Self::Having { op, expr } => {
                op.collect_referenced_vars(out);
                expr.collect_vars(out);
            }
            Self::Let { op, bindings } => {
                op.collect_referenced_vars(out);
                for (v, expr) in bindings {
                    out.insert(v.clone());
                    expr.collect_vars(out);
                }
            }
            Self::OrderBy { op, items, .. } => {
                op.collect_referenced_vars(out);
                for item in items {
                    item.collect_vars(out);
                }
            }
            Self::TopK {
                op,
                items,
                distinct_exprs,
                ..
            } => {
                op.collect_referenced_vars(out);
                for item in items {
                    item.collect_vars(out);
                }
                for expr in distinct_exprs {
                    expr.collect_vars(out);
                }
            }
            Self::GroupBy {
                op,
                group_items,
                aggregates,
            } => {
                op.collect_referenced_vars(out);
                for (expr, v) in group_items {
                    expr.collect_vars(out);
                    out.insert(v.clone());
                }
                for agg in aggregates {
                    if let Some(expr) = &agg.expr {
                        expr.collect_vars(out);
                    }
                    out.insert(agg.target_var.clone());
                }
            }
            Self::Return { op, projection, .. } => {
                op.collect_referenced_vars(out);
                for (expr, v) in projection {
                    expr.collect_vars(out);
                    out.insert(v.clone());
                }
            }
            Self::Sequence(ops) => {
                for op in ops {
                    op.collect_referenced_vars(out);
                }
            }
            Self::Optional { left, right }
            | Self::SemiJoin { left, right }
            | Self::AntiJoin { left, right } => {
                left.collect_referenced_vars(out);
                right.collect_referenced_vars(out);
            }
            Self::HashJoin {
                left,
                right,
                left_keys,
                right_keys,
            } => {
                left.collect_referenced_vars(out);
                right.collect_referenced_vars(out);
                for k in left_keys.iter().chain(right_keys.iter()) {
                    k.collect_vars(out);
                }
            }
            Self::Union {
                branches, out_vars, ..
            } => {
                for (op, _) in branches {
                    op.collect_referenced_vars(out);
                }
                for v in out_vars {
                    out.insert(v.clone());
                }
            }
            Self::Explain { op, .. } => op.collect_referenced_vars(out),
            Self::Update { input, .. } => {
                if let Some(op) = input {
                    op.collect_referenced_vars(out);
                }
            }
            Self::Call { call, yield_vars } => {
                call.visit_exprs(&mut |arg| arg.collect_vars(out));
                for (_, v) in yield_vars {
                    out.insert(v.clone());
                }
            }
            Self::ShowIndexes { out_vars, .. }
            | Self::ShowTextIndexes { out_vars, .. }
            | Self::ShowBm25Indexes { out_vars, .. } => {
                for v in out_vars {
                    out.insert(v.clone());
                }
            }
            Self::Describe {
                input,
                target,
                out_vars,
                ..
            } => {
                if let Some(child) = input {
                    child.collect_referenced_vars(out);
                }
                if let DescribeTarget::Var(v) = target {
                    out.insert(v.clone());
                }
                for v in out_vars {
                    out.insert(v.clone());
                }
            }
            Self::UnitTable => {}
        }
    }
}

impl fmt::Display for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.print_indent(f, 0)
    }
}

impl Op {
    fn print_indent(&self, f: &mut fmt::Formatter<'_>, indent: usize) -> fmt::Result {
        let pad = " ".repeat(indent);
        match self {
            Self::BasicGraphPattern(bgp) => {
                writeln!(f, "{}OpBasicGraphPattern(", pad)?;
                for nl in &bgp.node_labels {
                    writeln!(f, "{}  NodeLabel({}, {})", pad, nl.node, nl.label)?;
                }
                for edge in &bgp.edges {
                    writeln!(
                        f,
                        "{}  EdgePattern(from: {}, to: {}, label: {}, edge: {})",
                        pad, edge.from, edge.to, edge.label, edge.edge
                    )?;
                }
                for np in &bgp.node_properties {
                    writeln!(
                        f,
                        "{}  NodeProperty({}, {}, {:?})",
                        pad, np.node, np.key, np.value
                    )?;
                }
                for ep in &bgp.edge_properties {
                    writeln!(
                        f,
                        "{}  EdgeProperty({}, {}, {:?})",
                        pad, ep.edge, ep.key, ep.value
                    )?;
                }
                for path in &bgp.paths {
                    writeln!(f, "{}  PathPattern({})", pad, path)?;
                }
                for dv in &bgp.disjoint_vars {
                    writeln!(f, "{}  DisjointVar({})", pad, dv)?;
                }
                writeln!(f, "{})", pad)
            }
            Self::Where { op, expr } => {
                writeln!(f, "{}OpWhere({})", pad, expr)?;
                op.print_indent(f, indent + 2)
            }
            Self::Having { op, expr } => {
                writeln!(f, "{}OpHaving({})", pad, expr)?;
                op.print_indent(f, indent + 2)
            }
            Self::Let { op, bindings } => {
                write!(f, "{}OpLet(", pad)?;
                for (i, (var, expr)) in bindings.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{} = {}", var, expr)?;
                }
                writeln!(f, ")")?;
                op.print_indent(f, indent + 2)
            }
            Self::OrderBy {
                op,
                items,
                ascending,
            } => {
                write!(f, "{}OpOrderBy(", pad)?;
                for (i, (expr, asc)) in items.iter().zip(ascending).enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{} {}", expr, if *asc { "ASC" } else { "DESC" })?;
                }
                writeln!(f, ")")?;
                op.print_indent(f, indent + 2)
            }
            Self::TopK {
                op,
                items,
                ascending,
                limit,
                offset,
                distinct_exprs,
            } => {
                write!(f, "{}OpTopK(", pad)?;
                for (i, (expr, asc)) in items.iter().zip(ascending).enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{} {}", expr, if *asc { "ASC" } else { "DESC" })?;
                }
                if distinct_exprs.is_empty() {
                    writeln!(f, "; LIMIT {}, OFFSET {})", limit, offset)?;
                } else {
                    writeln!(f, "; DISTINCT, LIMIT {}, OFFSET {})", limit, offset)?;
                }
                op.print_indent(f, indent + 2)
            }
            Self::GroupBy {
                op,
                group_items,
                aggregates,
            } => {
                write!(f, "{}OpGroupBy(groups=[", pad)?;
                for (i, (expr, var)) in group_items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{} AS {}", expr, var)?;
                }
                write!(f, "], aggs=[")?;
                for (i, agg) in aggregates.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    let d = if agg.distinct { "DISTINCT " } else { "" };
                    match &agg.expr {
                        None => write!(f, "{}({}*) AS {}", agg.kind, d, agg.target_var)?,
                        Some(e) => write!(f, "{}({}{}) AS {}", agg.kind, d, e, agg.target_var)?,
                    }
                }
                writeln!(f, "])")?;
                op.print_indent(f, indent + 2)
            }
            Self::Return {
                op,
                projection,
                distinct,
                limit,
                offset,
            } => {
                write!(f, "{}OpReturn(", pad)?;
                if *distinct {
                    write!(f, "DISTINCT ")?;
                }
                for (i, (expr, var)) in projection.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{} AS {}", expr, var)?;
                }
                if let Some(l) = limit {
                    write!(f, "; LIMIT {}", l)?;
                }
                if let Some(o) = offset {
                    write!(f, "; OFFSET {}", o)?;
                }
                writeln!(f, ")")?;
                op.print_indent(f, indent + 2)
            }
            Self::Sequence(ops) => {
                writeln!(f, "{}OpSequence(", pad)?;
                for child in ops {
                    child.print_indent(f, indent + 2)?;
                }
                writeln!(f, "{})", pad)
            }
            Self::Optional { left, right } => {
                writeln!(f, "{}OpOptional(", pad)?;
                left.print_indent(f, indent + 2)?;
                right.print_indent(f, indent + 2)?;
                writeln!(f, "{})", pad)
            }
            Self::SemiJoin { left, right } => {
                writeln!(f, "{}OpSemiJoin(", pad)?;
                left.print_indent(f, indent + 2)?;
                right.print_indent(f, indent + 2)?;
                writeln!(f, "{})", pad)
            }
            Self::AntiJoin { left, right } => {
                writeln!(f, "{}OpAntiJoin(", pad)?;
                left.print_indent(f, indent + 2)?;
                right.print_indent(f, indent + 2)?;
                writeln!(f, "{})", pad)
            }
            Self::HashJoin {
                left,
                right,
                left_keys,
                right_keys,
            } => {
                write!(f, "{}OpHashJoin(", pad)?;
                for (i, (l, r)) in left_keys.iter().zip(right_keys).enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{} == {}", l, r)?;
                }
                writeln!(f, ")")?;
                left.print_indent(f, indent + 2)?;
                right.print_indent(f, indent + 2)?;
                writeln!(f, "{})", pad)
            }
            Self::Union { branches, all, .. } => {
                writeln!(f, "{}OpUnion({}", pad, if *all { "ALL" } else { "DISTINCT" })?;
                for (branch, _) in branches {
                    branch.print_indent(f, indent + 2)?;
                }
                writeln!(f, "{})", pad)
            }
            Self::UnitTable => {
                writeln!(f, "{}OpUnitTable", pad)
            }
            Self::Explain { op, analyze } => {
                if *analyze {
                    writeln!(f, "{}OpExplainAnalyze", pad)?;
                } else {
                    writeln!(f, "{}OpExplain", pad)?;
                }
                op.print_indent(f, indent + 2)
            }
            Self::Update { input, actions } => {
                writeln!(f, "{}OpUpdate(", pad)?;
                for action in actions {
                    writeln!(f, "{}  {}", pad, action)?;
                }
                if let Some(op) = input {
                    op.print_indent(f, indent + 2)?;
                }
                writeln!(f, "{})", pad)
            }
            Self::Call { call, yield_vars } => {
                write!(f, "{}OpCall({}(", pad, call.kind())?;
                match call {
                    ProcedureCall::TextSearch { args } => {
                        for (i, arg) in args.iter().enumerate() {
                            if i > 0 {
                                write!(f, ", ")?;
                            }
                            write!(f, "{}", arg)?;
                        }
                    }
                    ProcedureCall::Bm25Search(args) => {
                        write!(f, "{}, {}", args.index_name, args.query)?;
                        if let Some(lim) = &args.limit {
                            write!(f, ", {}", lim)?;
                        }
                    }
                    ProcedureCall::HybridSearch(args) => {
                        write!(
                            f,
                            "sparse=({}, {}), dense=({}, {})",
                            args.sparse_index,
                            args.sparse_query,
                            args.dense_property,
                            args.dense_query
                        )?;
                    }
                }
                write!(f, ") -> [")?;
                for (i, (slot, var)) in yield_vars.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{} AS {}", slot, var)?;
                }
                writeln!(f, "])")
            }
            Self::ShowIndexes { .. } => {
                writeln!(f, "{}OpShowIndexes", pad)
            }
            Self::ShowTextIndexes { .. } => {
                writeln!(f, "{}OpShowTextIndexes", pad)
            }
            Self::ShowBm25Indexes { .. } => {
                writeln!(f, "{}OpShowBm25Indexes", pad)
            }
            Self::Describe {
                input,
                target,
                flags,
                limit,
                offset,
                ..
            } => {
                write!(f, "{}OpDescribe(", pad)?;
                for flag in flags {
                    write!(f, "{} ", flag)?;
                }
                write!(f, "{}", target)?;
                if let Some(lim) = limit {
                    write!(f, " LIMIT {}", lim)?;
                }
                if let Some(off) = offset {
                    write!(f, " OFFSET {}", off)?;
                }
                writeln!(f, ")")?;
                if let Some(child) = input {
                    child.print_indent(f, indent + 2)?;
                }
                Ok(())
            }
        }
    }
}
