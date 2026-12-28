use std::fmt;

use crate::catalog::{IndexTarget, NodeName};
use crate::query::logical::expr::LogicalExpr;
use crate::query::var::{Var, VarManager};
use crate::storage::sparse_search::{Bm25Backend, StemmerType, StopwordList};
use crate::storage::text_search::{NormalizeType, TokenizeType};

/// Target node specification inside an `INSERT` pattern.
#[derive(Debug, Clone, PartialEq)]
pub enum InsertNodeTarget {
    /// Fixed node name (e.g. `N1`, `"Alice"`, `_n42`, `0xCAFE`, UUID) — get-or-create semantics.
    Named(NodeName),
    /// Bound or unbound query variable (e.g. `?a`) — reuses bound `NodeId` or creates anonymous `_n<id>`.
    Var(Var),
    /// Anonymous node (`()` or `(:Label ...)`) — always creates a fresh `_n<id>` node.
    Anonymous,
}

impl fmt::Display for InsertNodeTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Named(name) => write!(f, "{}", name),
            Self::Var(v) => write!(f, "{}", v),
            Self::Anonymous => write!(f, "_anon"),
        }
    }
}

/// Target entity specification inside a `[DETACH] DELETE` clause.
#[derive(Debug, Clone, PartialEq)]
pub enum DeleteTarget {
    /// Bound query variable (e.g. `?n`, `?e`).
    Var(Var),
    /// Fixed node name (e.g. `X1`, `"Alice"`, `_n42`, `0xCAFE`, UUID).
    Node(NodeName),
    /// Fixed edge ID (e.g. `_e123`).
    Edge(u64),
}

impl fmt::Display for DeleteTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Var(v) => write!(f, "{}", v),
            Self::Node(name) => write!(f, "{}", name),
            Self::Edge(id) => write!(f, "_e{}", id),
        }
    }
}

/// Atomic mutation action inside an `Op::Update` plan.
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateAction {
    InsertNode {
        target: InsertNodeTarget,
        labels: Vec<String>,
        properties: Vec<(String, LogicalExpr)>,
    },
    InsertEdge {
        from: InsertNodeTarget,
        to: InsertNodeTarget,
        label: String,
        edge_var: Option<Var>,
        properties: Vec<(String, LogicalExpr)>,
    },
    SetProperty {
        target: Var,
        key: String,
        value: LogicalExpr,
    },
    SetLabel {
        target: Var,
        label: String,
    },
    RemoveProperty {
        target: Var,
        key: String,
    },
    RemoveLabel {
        target: Var,
        label: String,
    },
    Delete {
        targets: Vec<DeleteTarget>,
        detach: bool,
    },
    CreateTextIndex {
        name: String,
        property: String,
        target: IndexTarget,
        normalization: NormalizeType,
        tokenization: TokenizeType,
    },
    DropTextIndex {
        name: String,
    },
    CreateBm25Index {
        name: String,
        property: String,
        target: IndexTarget,
        normalization: NormalizeType,
        tokenization: TokenizeType,
        stopwords: StopwordList,
        k1: f64,
        b: f64,
        backend: Bm25Backend,
        stemmer: StemmerType,
    },
    DropBm25Index {
        name: String,
    },
    Reindex {
        name: String,
    },
}

impl UpdateAction {
    pub fn collect_params(&self, out: &mut Vec<String>) {
        match self {
            Self::InsertNode { properties, .. } | Self::InsertEdge { properties, .. } => {
                for (_, expr) in properties {
                    expr.collect_params(out);
                }
            }
            Self::SetProperty { value, .. } => value.collect_params(out),
            Self::SetLabel { .. }
            | Self::RemoveProperty { .. }
            | Self::RemoveLabel { .. }
            | Self::Delete { .. }
            | Self::CreateTextIndex { .. }
            | Self::DropTextIndex { .. }
            | Self::CreateBm25Index { .. }
            | Self::DropBm25Index { .. }
            | Self::Reindex { .. } => {}
        }
    }

    pub fn collect_properties(&self, out: &mut Vec<(Var, String)>) {
        match self {
            Self::InsertNode { properties, .. } | Self::InsertEdge { properties, .. } => {
                for (_, expr) in properties {
                    expr.collect_properties(out);
                }
            }
            Self::SetProperty { value, .. } => value.collect_properties(out),
            Self::SetLabel { .. }
            | Self::RemoveProperty { .. }
            | Self::RemoveLabel { .. }
            | Self::Delete { .. }
            | Self::CreateTextIndex { .. }
            | Self::DropTextIndex { .. }
            | Self::CreateBm25Index { .. }
            | Self::DropBm25Index { .. }
            | Self::Reindex { .. } => {}
        }
    }

    /// Synchronizes all embedded `Var` copies with their final canonical definitions in `var_mgr`.
    pub fn refresh_vars(&mut self, var_mgr: &VarManager) {
        match self {
            Self::InsertNode {
                target, properties, ..
            } => {
                if let InsertNodeTarget::Var(v) = target {
                    var_mgr.refresh_var(v);
                }
                for (_, expr) in properties {
                    expr.refresh_vars(var_mgr);
                }
            }
            Self::InsertEdge {
                from,
                to,
                edge_var,
                properties,
                ..
            } => {
                if let InsertNodeTarget::Var(v) = from {
                    var_mgr.refresh_var(v);
                }
                if let InsertNodeTarget::Var(v) = to {
                    var_mgr.refresh_var(v);
                }
                if let Some(ev) = edge_var {
                    var_mgr.refresh_var(ev);
                }
                for (_, expr) in properties {
                    expr.refresh_vars(var_mgr);
                }
            }
            Self::SetProperty { target, value, .. } => {
                var_mgr.refresh_var(target);
                value.refresh_vars(var_mgr);
            }
            Self::SetLabel { target, .. }
            | Self::RemoveProperty { target, .. }
            | Self::RemoveLabel { target, .. } => {
                var_mgr.refresh_var(target);
            }
            Self::Delete { targets, .. } => {
                for t in targets {
                    if let DeleteTarget::Var(v) = t {
                        var_mgr.refresh_var(v);
                    }
                }
            }
            Self::CreateTextIndex { .. }
            | Self::DropTextIndex { .. }
            | Self::CreateBm25Index { .. }
            | Self::DropBm25Index { .. }
            | Self::Reindex { .. } => {}
        }
    }
}

impl fmt::Display for UpdateAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InsertNode {
                target,
                labels,
                properties,
            } => {
                write!(f, "InsertNode({}", target)?;
                for l in labels {
                    write!(f, " :{}", l)?;
                }
                if !properties.is_empty() {
                    write!(f, " {{")?;
                    for (i, (k, e)) in properties.iter().enumerate() {
                        if i > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{}: {}", k, e)?;
                    }
                    write!(f, "}}")?;
                }
                write!(f, ")")
            }
            Self::InsertEdge {
                from,
                to,
                label,
                edge_var,
                properties,
            } => {
                write!(f, "InsertEdge(({})-[", from)?;
                if let Some(ev) = edge_var {
                    write!(f, "{} ", ev)?;
                }
                write!(f, ":{}", label)?;
                if !properties.is_empty() {
                    write!(f, " {{")?;
                    for (i, (k, e)) in properties.iter().enumerate() {
                        if i > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{}: {}", k, e)?;
                    }
                    write!(f, "}}")?;
                }
                write!(f, "]->({}))", to)
            }
            Self::SetProperty { target, key, value } => {
                write!(f, "SetProperty({}.{} = {})", target, key, value)
            }
            Self::SetLabel { target, label } => write!(f, "SetLabel({} :{})", target, label),
            Self::RemoveProperty { target, key } => write!(f, "RemoveProperty({}.{})", target, key),
            Self::RemoveLabel { target, label } => write!(f, "RemoveLabel({} :{})", target, label),
            Self::Delete { targets, detach } => {
                if *detach {
                    write!(f, "DetachDelete(")?;
                } else {
                    write!(f, "Delete(")?;
                }
                for (i, v) in targets.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", v)?;
                }
                write!(f, ")")
            }
            Self::CreateTextIndex {
                name,
                property,
                target,
                normalization,
                tokenization,
            } => write!(
                f,
                "CreateTextIndex(\"{}\", target={}, property=\"{}\", normalization={}, tokenization={})",
                name, target, property, normalization, tokenization
            ),
            Self::DropTextIndex { name } => write!(f, "DropTextIndex(\"{}\")", name),
            Self::CreateBm25Index {
                name,
                property,
                target,
                normalization,
                tokenization,
                stopwords,
                k1,
                b,
                backend,
                stemmer,
            } => write!(
                f,
                "CreateBm25Index(\"{}\", target={}, property=\"{}\", normalization={}, tokenization={}, stopwords={}, k1={}, b={}, backend={}, stemmer={})",
                name,
                target,
                property,
                normalization,
                tokenization,
                stopwords,
                k1,
                b,
                backend.as_str(),
                stemmer
            ),
            Self::DropBm25Index { name } => write!(f, "DropBm25Index(\"{}\")", name),
            Self::Reindex { name } => write!(f, "Reindex(\"{}\")", name),
        }
    }
}
