use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::catalog::datetime::DateTime;
use crate::catalog::decimal::Decimal;
use crate::catalog::graph_catalog::GraphCatalog;
use crate::catalog::ids::{KeyId, LabelId, NodeId};
use crate::catalog::node_name::NodeName;
use crate::catalog::tensor::Tensor;
use crate::catalog::value::Value;
use crate::error::Result;

/// A graph node with its internal numeric ID and resolved [`NodeName`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedNode {
    pub id: u64,
    pub name: NodeName,
}

/// One traversal step inside a [`ResolvedPath`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPathStep {
    pub edge_id: u64,
    pub label: Arc<str>,
    pub inverse: bool,
}

/// A graph path with all node names and edge labels resolved via [`GraphCatalog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPath {
    pub nodes: Vec<Arc<ResolvedNode>>,
    pub steps: Vec<ResolvedPathStep>,
}

/// Self-contained query result value with all catalog entity IDs (`NodeId`, `LabelId`, `KeyId`,
/// `GraphPath`) already resolved against a [`GraphCatalog`].
///
/// Unlike raw [`Value`], this type carries no opaque catalog IDs and can be serialized directly
/// over network/IPC boundaries or converted into host-language values without holding a catalog
/// reference.
#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedValue {
    Null,
    Int(i64),
    Double(f64),
    Decimal(Decimal),
    Bool(bool),
    DateTime(DateTime),
    String(Arc<str>),
    Node(Arc<ResolvedNode>),
    Edge(u64),
    Label(Arc<str>),
    Key(Arc<str>),
    List(Vec<ResolvedValue>),
    Dict(BTreeMap<String, ResolvedValue>),
    Tensor(Tensor),
    Path(Box<ResolvedPath>),
}

/// Resolves raw engine [`Value`]s against a [`GraphCatalog`], caching node, label, and property
/// key lookups for the lifetime of a single statement or result batch.
///
/// Must not outlive the read permit / statement it is created for.
pub struct ValueResolver<'a> {
    catalog: &'a GraphCatalog,
    nodes: HashMap<u64, Arc<ResolvedNode>>,
    labels: HashMap<u32, Arc<str>>,
    keys: HashMap<u32, Arc<str>>,
}

impl<'a> ValueResolver<'a> {
    pub fn new(catalog: &'a GraphCatalog) -> Self {
        Self {
            catalog,
            nodes: HashMap::new(),
            labels: HashMap::new(),
            keys: HashMap::new(),
        }
    }

    /// Resolves a single [`Value`] recursively into a self-contained [`ResolvedValue`].
    pub fn resolve(&mut self, value: Value) -> Result<ResolvedValue> {
        Ok(match value {
            Value::Null => ResolvedValue::Null,
            Value::Int(i) => ResolvedValue::Int(i),
            Value::Double(f) => ResolvedValue::Double(f),
            Value::Decimal(d) => ResolvedValue::Decimal(d),
            Value::Bool(b) => ResolvedValue::Bool(b),
            Value::DateTime(dt) => ResolvedValue::DateTime(dt),
            Value::String(s) => ResolvedValue::String(s),
            Value::Node(nid) => ResolvedValue::Node(self.resolve_node(nid)?),
            Value::Edge(eid) => ResolvedValue::Edge(eid.id),
            Value::Label(lid) => ResolvedValue::Label(self.resolve_label(lid)),
            Value::Key(kid) => ResolvedValue::Key(self.resolve_key(kid)),
            Value::List(items) => {
                let mut resolved = Vec::with_capacity(items.len());
                for item in items {
                    resolved.push(self.resolve(item)?);
                }
                ResolvedValue::List(resolved)
            }
            Value::Dict(map) => {
                let mut resolved = BTreeMap::new();
                for (k, v) in map {
                    resolved.insert(k, self.resolve(v)?);
                }
                ResolvedValue::Dict(resolved)
            }
            Value::Tensor(t) => ResolvedValue::Tensor(t),
            Value::Path(p) => {
                let mut nodes = Vec::with_capacity(p.steps.len() + 1);
                for nid in p.nodes() {
                    nodes.push(self.resolve_node(nid)?);
                }
                let mut steps = Vec::with_capacity(p.steps.len());
                for step in &p.steps {
                    steps.push(ResolvedPathStep {
                        edge_id: step.edge_id.id,
                        label: self.resolve_label(step.label_id),
                        inverse: step.inverse,
                    });
                }
                ResolvedValue::Path(Box::new(ResolvedPath { nodes, steps }))
            }
        })
    }

    /// Resolves every value in a row slice, cloning engine values as needed.
    pub fn resolve_slice(&mut self, values: &[Value]) -> Result<Vec<ResolvedValue>> {
        let mut out = Vec::with_capacity(values.len());
        for v in values {
            out.push(self.resolve(v.clone())?);
        }
        Ok(out)
    }

    /// Resolves every value in an owned row vector without cloning the raw [`Value`]s.
    pub fn resolve_vec(&mut self, values: Vec<Value>) -> Result<Vec<ResolvedValue>> {
        let mut out = Vec::with_capacity(values.len());
        for v in values {
            out.push(self.resolve(v)?);
        }
        Ok(out)
    }

    pub fn resolve_node(&mut self, nid: NodeId) -> Result<Arc<ResolvedNode>> {
        if let Some(node) = self.nodes.get(&nid.id) {
            return Ok(Arc::clone(node));
        }
        let name = match self.catalog.get_node_name_typed(nid)? {
            Some(name) => name,
            None => NodeName::Uint64(nid.id),
        };
        let node = Arc::new(ResolvedNode { id: nid.id, name });
        self.nodes.insert(nid.id, Arc::clone(&node));
        Ok(node)
    }

    pub fn resolve_label(&mut self, lid: LabelId) -> Arc<str> {
        if let Some(label) = self.labels.get(&lid.id) {
            return Arc::clone(label);
        }
        let resolved: Arc<str> = self
            .catalog
            .get_label_name(lid)
            .unwrap_or_else(|| format!("Label({})", lid.id))
            .into();
        self.labels.insert(lid.id, Arc::clone(&resolved));
        resolved
    }

    pub fn resolve_key(&mut self, kid: KeyId) -> Arc<str> {
        if let Some(key) = self.keys.get(&kid.id) {
            return Arc::clone(key);
        }
        let resolved: Arc<str> = self
            .catalog
            .get_key_name(kid)
            .unwrap_or_else(|| format!("Key({})", kid.id))
            .into();
        self.keys.insert(kid.id, Arc::clone(&resolved));
        resolved
    }
}
