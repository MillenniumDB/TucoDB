use std::collections::HashSet;
use std::fmt;

use crate::query::logical::expr::{DerivedExpr, LogicalExpr};
use crate::query::logical::pattern::OpBasicGraphPattern;
use crate::query::logical::update::UpdateAction;
use crate::query::var::Var;

/// Logical query operator corresponding to the C++ MQL `Op` AST interface.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    BasicGraphPattern(OpBasicGraphPattern),
    Where {
        op: Box<Op>,
        expr: LogicalExpr,
    },
    OrderBy {
        op: Box<Op>,
        items: Vec<LogicalExpr>,
        ascending: Vec<bool>,
    },
    Return {
        op: Box<Op>,
        projection: Vec<(LogicalExpr, Var)>,
        distinct: bool,
        limit: Option<u64>,
        offset: Option<u64>,
    },
    Sequence(Vec<Op>),
    UnitTable,
    Explain {
        op: Box<Op>,
        analyze: bool,
    },
    Update {
        input: Option<Box<Op>>,
        actions: Vec<UpdateAction>,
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

    pub fn r#where(self, expr: LogicalExpr) -> Self {
        Self::Where {
            op: Box::new(self),
            expr,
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

    /// Recursively collects all variables mentioned in this logical plan.
    pub fn get_all_vars(&self) -> HashSet<Var> {
        let mut vars = HashSet::new();
        self.collect_vars(&mut vars);
        vars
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

    fn collect_params(&self, out: &mut Vec<String>) {
        match self {
            Self::BasicGraphPattern(_) | Self::UnitTable => {}
            Self::Where { op, expr } => {
                op.collect_params(out);
                expr.collect_params(out);
            }
            Self::OrderBy { op, items, .. } => {
                op.collect_params(out);
                for item in items {
                    item.collect_params(out);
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
        }
    }

    fn collect_derived_exprs(&self, out: &mut Vec<DerivedExpr>) {
        match self {
            Self::BasicGraphPattern(_) | Self::UnitTable => {}
            Self::Where { op, expr } => {
                op.collect_derived_exprs(out);
                expr.collect_derived_exprs(out);
            }
            Self::OrderBy { op, items, .. } => {
                op.collect_derived_exprs(out);
                for item in items {
                    item.collect_derived_exprs(out);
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
            Self::Explain { op, .. } => {
                op.collect_derived_exprs(out);
            }
            Self::Update { input, .. } => {
                if let Some(op) = input {
                    op.collect_derived_exprs(out);
                }
            }
        }
    }

    fn collect_properties(&self, out: &mut Vec<(Var, String)>) {
        match self {
            Self::BasicGraphPattern(_) | Self::UnitTable => {}
            Self::Where { op, expr } => {
                op.collect_properties(out);
                expr.collect_properties(out);
            }
            Self::OrderBy { op, items, .. } => {
                op.collect_properties(out);
                for item in items {
                    item.collect_properties(out);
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
                for dv in &bgp.disjoint_vars {
                    out.insert(dv.clone());
                }
            }
            Self::Where { op, .. } => {
                op.collect_vars(out);
            }
            Self::OrderBy { op, .. } => {
                op.collect_vars(out);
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
            Self::Explain { op, .. } => {
                op.collect_vars(out);
            }
            Self::Update { input, .. } => {
                if let Some(op) = input {
                    op.collect_vars(out);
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
                for dv in &bgp.disjoint_vars {
                    writeln!(f, "{}  DisjointVar({})", pad, dv)?;
                }
                writeln!(f, "{})", pad)
            }
            Self::Where { op, expr } => {
                writeln!(f, "{}OpWhere({})", pad, expr)?;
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
        }
    }
}
