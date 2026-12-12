use std::fmt;

use crate::catalog::Value;
use crate::catalog::ids::{EdgeId, LabelId, NodeId};
use crate::query::logical::path::PathPattern;
use crate::query::var::{Var, VarManager};

/// Represents either an unbound/bound query variable or a concrete term/constant ID.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum VarOr<T> {
    Var(Var),
    Term(T),
}

impl<T> VarOr<T> {
    pub fn is_var(&self) -> bool {
        matches!(self, Self::Var(_))
    }

    pub fn is_term(&self) -> bool {
        matches!(self, Self::Term(_))
    }

    pub fn get_var(&self) -> Option<&Var> {
        match self {
            Self::Var(v) => Some(v),
            Self::Term(_) => None,
        }
    }

    pub fn get_term(&self) -> Option<&T> {
        match self {
            Self::Var(_) => None,
            Self::Term(t) => Some(t),
        }
    }

    pub fn refresh_var(&mut self, var_mgr: &VarManager) {
        if let Self::Var(v) = self {
            var_mgr.refresh_var(v);
        }
    }
}

impl From<Var> for VarOr<NodeId> {
    fn from(v: Var) -> Self {
        Self::Var(v)
    }
}

impl From<Var> for VarOr<EdgeId> {
    fn from(v: Var) -> Self {
        Self::Var(v)
    }
}

impl From<Var> for VarOr<LabelId> {
    fn from(v: Var) -> Self {
        Self::Var(v)
    }
}

impl From<Var> for VarOr<String> {
    fn from(v: Var) -> Self {
        Self::Var(v)
    }
}

impl<const M: usize> From<Var> for VarOr<[u8; M]> {
    fn from(v: Var) -> Self {
        Self::Var(v)
    }
}

impl<T> From<T> for VarOr<T> {
    fn from(t: T) -> Self {
        Self::Term(t)
    }
}

impl From<&str> for VarOr<String> {
    fn from(s: &str) -> Self {
        Self::Term(s.to_string())
    }
}

impl<T: fmt::Debug> fmt::Debug for VarOr<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Var(v) => write!(f, "{:?}", v),
            Self::Term(t) => write!(f, "{:?}", t),
        }
    }
}

impl<T: fmt::Display> fmt::Display for VarOr<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Var(v) => write!(f, "{}", v),
            Self::Term(t) => write!(f, "{}", t),
        }
    }
}

/// A node-label relationship pattern: `(node:label)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NodeLabel {
    pub node: VarOr<NodeId>,
    pub label: VarOr<String>,
}

impl NodeLabel {
    pub fn new(node: impl Into<VarOr<NodeId>>, label: impl Into<VarOr<String>>) -> Self {
        Self {
            node: node.into(),
            label: label.into(),
        }
    }
}

/// A directed edge relationship pattern: `(from)-[edge:label]->(to)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EdgePattern {
    pub from: VarOr<NodeId>,
    pub to: VarOr<NodeId>,
    pub label: VarOr<String>,
    pub edge: VarOr<EdgeId>,
}

impl EdgePattern {
    pub fn new(
        from: impl Into<VarOr<NodeId>>,
        to: impl Into<VarOr<NodeId>>,
        label: impl Into<VarOr<String>>,
        edge: impl Into<VarOr<EdgeId>>,
    ) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
            label: label.into(),
            edge: edge.into(),
        }
    }
}

/// A node property pattern: `node.key == value`.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeProperty {
    pub node: VarOr<NodeId>,
    pub key: String,
    pub value: Value,
}

impl NodeProperty {
    pub fn new(
        node: impl Into<VarOr<NodeId>>,
        key: impl Into<String>,
        value: impl Into<Value>,
    ) -> Self {
        Self {
            node: node.into(),
            key: key.into(),
            value: value.into(),
        }
    }
}

/// An edge property pattern: `edge.key == value`.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgeProperty {
    pub edge: VarOr<EdgeId>,
    pub key: String,
    pub value: Value,
}

impl EdgeProperty {
    pub fn new(
        edge: impl Into<VarOr<EdgeId>>,
        key: impl Into<String>,
        value: impl Into<Value>,
    ) -> Self {
        Self {
            edge: edge.into(),
            key: key.into(),
            value: value.into(),
        }
    }
}

/// Inclusive or exclusive bound value for a pushed-down property range scan.
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyBound {
    pub value: Value,
    pub inclusive: bool,
}

impl PropertyBound {
    pub fn inclusive(value: impl Into<Value>) -> Self {
        Self {
            value: value.into(),
            inclusive: true,
        }
    }

    pub fn exclusive(value: impl Into<Value>) -> Self {
        Self {
            value: value.into(),
            inclusive: false,
        }
    }
}

/// Pushed-down node property range constraint: `min <= node.key <= max`.
#[derive(Debug, Clone, PartialEq)]
pub struct NodePropertyRange {
    pub node: VarOr<NodeId>,
    pub key: String,
    pub min: Option<PropertyBound>,
    pub max: Option<PropertyBound>,
}

impl NodePropertyRange {
    pub fn new(
        node: impl Into<VarOr<NodeId>>,
        key: impl Into<String>,
        min: Option<PropertyBound>,
        max: Option<PropertyBound>,
    ) -> Self {
        Self {
            node: node.into(),
            key: key.into(),
            min,
            max,
        }
    }
}

/// Pushed-down edge property range constraint: `min <= edge.key <= max`.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgePropertyRange {
    pub edge: VarOr<EdgeId>,
    pub key: String,
    pub min: Option<PropertyBound>,
    pub max: Option<PropertyBound>,
}

impl EdgePropertyRange {
    pub fn new(
        edge: impl Into<VarOr<EdgeId>>,
        key: impl Into<String>,
        min: Option<PropertyBound>,
        max: Option<PropertyBound>,
    ) -> Self {
        Self {
            edge: edge.into(),
            key: key.into(),
            min,
            max,
        }
    }
}

/// Logical Basic Graph Pattern (BGP) combining node labels, edges, properties, ranges, paths, and disjoint vars.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpBasicGraphPattern {
    pub node_labels: Vec<NodeLabel>,
    pub edges: Vec<EdgePattern>,
    pub node_properties: Vec<NodeProperty>,
    pub edge_properties: Vec<EdgeProperty>,
    pub node_property_ranges: Vec<NodePropertyRange>,
    pub edge_property_ranges: Vec<EdgePropertyRange>,
    pub paths: Vec<PathPattern>,
    pub disjoint_vars: Vec<Var>,
}

impl OpBasicGraphPattern {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_node_label(
        &mut self,
        node: impl Into<VarOr<NodeId>>,
        label: impl Into<VarOr<String>>,
    ) -> &mut Self {
        self.node_labels.push(NodeLabel::new(node, label));
        self
    }

    pub fn add_edge(
        &mut self,
        from: impl Into<VarOr<NodeId>>,
        to: impl Into<VarOr<NodeId>>,
        label: impl Into<VarOr<String>>,
        edge: impl Into<VarOr<EdgeId>>,
    ) -> &mut Self {
        self.edges.push(EdgePattern::new(from, to, label, edge));
        self
    }

    pub fn add_node_property(
        &mut self,
        node: impl Into<VarOr<NodeId>>,
        key: impl Into<String>,
        value: impl Into<Value>,
    ) -> &mut Self {
        self.node_properties
            .push(NodeProperty::new(node, key, value));
        self
    }

    pub fn add_edge_property(
        &mut self,
        edge: impl Into<VarOr<EdgeId>>,
        key: impl Into<String>,
        value: impl Into<Value>,
    ) -> &mut Self {
        self.edge_properties
            .push(EdgeProperty::new(edge, key, value));
        self
    }

    pub fn add_disjoint_var(&mut self, var: Var) -> &mut Self {
        self.disjoint_vars.push(var);
        self
    }

    /// Synchronizes all embedded `Var` copies with their final canonical definitions in `var_mgr`.
    pub fn refresh_vars(&mut self, var_mgr: &VarManager) {
        for nl in &mut self.node_labels {
            nl.node.refresh_var(var_mgr);
            nl.label.refresh_var(var_mgr);
        }
        for edge in &mut self.edges {
            edge.from.refresh_var(var_mgr);
            edge.to.refresh_var(var_mgr);
            edge.label.refresh_var(var_mgr);
            edge.edge.refresh_var(var_mgr);
        }
        for np in &mut self.node_properties {
            np.node.refresh_var(var_mgr);
        }
        for ep in &mut self.edge_properties {
            ep.edge.refresh_var(var_mgr);
        }
        for npr in &mut self.node_property_ranges {
            npr.node.refresh_var(var_mgr);
        }
        for epr in &mut self.edge_property_ranges {
            epr.edge.refresh_var(var_mgr);
        }
        for path in &mut self.paths {
            path.from.refresh_var(var_mgr);
            path.to.refresh_var(var_mgr);
            if let Some(v) = &mut path.path_var {
                var_mgr.refresh_var(v);
            }
        }
        for dv in &mut self.disjoint_vars {
            var_mgr.refresh_var(dv);
        }
    }
}
