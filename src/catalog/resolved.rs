use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::catalog::datetime::DateTime;
use crate::catalog::decimal::Decimal;
use crate::catalog::graph_catalog::GraphCatalog;
use crate::catalog::ids::{GraphSlot, KeyId, LabelId, NodeId};
use crate::catalog::node_name::NodeName;
use crate::catalog::tensor::Tensor;
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::workspace::GraphContextEntry;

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
    /// Canonical graph name for paths produced by a multi-graph query (`None` for single-graph).
    pub graph: Option<Arc<str>>,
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
    /// Single-graph edge identifier (formats as `_e<id>`).
    Edge(u64),
    /// Multi-graph edge identifier carrying its canonical graph name (formats as `_e<id>@<graph>`).
    ScopedEdge {
        id: u64,
        graph: Arc<str>,
    },
    Label(Arc<str>),
    Key(Arc<str>),
    List(Vec<ResolvedValue>),
    Dict(BTreeMap<String, ResolvedValue>),
    Tensor(Tensor),
    Path(Box<ResolvedPath>),
}

/// Resolves raw engine [`Value`]s against one [`GraphCatalog`] (single-graph fast path) or a slice
/// of [`GraphContextEntry`] slots (multi-graph queries), caching node, label, and property key
/// lookups for the lifetime of a single statement or result batch.
///
/// Must not outlive the read permit / statement it is created for.
pub struct ValueResolver<'a> {
    catalog: &'a GraphCatalog,
    graphs: Option<&'a [GraphContextEntry]>,
    default_graph_name: Option<Arc<str>>,
    multi_graph: bool,
    always_tag_graph: bool,
    nodes: HashMap<u64, Arc<ResolvedNode>>,
    labels: HashMap<u32, Arc<str>>,
    keys: HashMap<u32, Arc<str>>,
    scoped_nodes: HashMap<(GraphSlot, u64), Arc<ResolvedNode>>,
    scoped_labels: HashMap<(GraphSlot, u32), Arc<str>>,
}

impl<'a> ValueResolver<'a> {
    pub fn new(catalog: &'a GraphCatalog) -> Self {
        Self {
            catalog,
            graphs: None,
            default_graph_name: None,
            multi_graph: false,
            always_tag_graph: false,
            nodes: HashMap::new(),
            labels: HashMap::new(),
            keys: HashMap::new(),
            scoped_nodes: HashMap::new(),
            scoped_labels: HashMap::new(),
        }
    }

    /// Creates a single-graph resolver that always attaches `graph_name` provenance to resolved
    /// edges (`ResolvedValue::ScopedEdge`) and paths (`ResolvedPath.graph = Some(...)`).
    /// Used by server TIPC streams so multi-tab UI clients always know which graph owns an edge.
    pub fn with_graph_name(catalog: &'a GraphCatalog, graph_name: Arc<str>) -> Self {
        Self {
            catalog,
            graphs: None,
            default_graph_name: Some(graph_name),
            multi_graph: false,
            always_tag_graph: true,
            nodes: HashMap::new(),
            labels: HashMap::new(),
            keys: HashMap::new(),
            scoped_nodes: HashMap::new(),
            scoped_labels: HashMap::new(),
        }
    }

    /// Creates a resolver aware of multiple attached graph slots. Edge and path values carry
    /// graph provenance (`ScopedEdge`, `ResolvedPath.graph`) only when `graphs.len() > 1`.
    pub fn with_graphs(catalog: &'a GraphCatalog, graphs: &'a [GraphContextEntry]) -> Self {
        Self {
            catalog,
            graphs: Some(graphs),
            default_graph_name: graphs.first().map(|e| Arc::clone(&e.name)),
            multi_graph: graphs.len() > 1,
            always_tag_graph: false,
            nodes: HashMap::new(),
            labels: HashMap::new(),
            keys: HashMap::new(),
            scoped_nodes: HashMap::new(),
            scoped_labels: HashMap::new(),
        }
    }

    /// Like [`Self::with_graphs`], but always attaches canonical graph provenance to edges and
    /// paths even when only 1 graph participated (used for workspace/server TIPC streams).
    pub fn with_graphs_always_provenance(
        catalog: &'a GraphCatalog,
        graphs: &'a [GraphContextEntry],
    ) -> Self {
        Self {
            catalog,
            graphs: Some(graphs),
            default_graph_name: graphs.first().map(|e| Arc::clone(&e.name)),
            multi_graph: graphs.len() > 1,
            always_tag_graph: true,
            nodes: HashMap::new(),
            labels: HashMap::new(),
            keys: HashMap::new(),
            scoped_nodes: HashMap::new(),
            scoped_labels: HashMap::new(),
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
            Value::NodeName(name) => ResolvedValue::Node(Arc::new(ResolvedNode {
                id: 0,
                name: (*name).clone(),
            })),
            Value::Edge(eid) => {
                if self.always_tag_graph
                    && let Some(ref g) = self.default_graph_name
                {
                    ResolvedValue::ScopedEdge {
                        id: eid.id,
                        graph: Arc::clone(g),
                    }
                } else {
                    ResolvedValue::Edge(eid.id)
                }
            }
            Value::ScopedEdge(slot, eid) => {
                if self.multi_graph || self.always_tag_graph {
                    let entry = self.slot_entry(slot)?;
                    ResolvedValue::ScopedEdge {
                        id: eid.id,
                        graph: Arc::clone(&entry.name),
                    }
                } else {
                    ResolvedValue::Edge(eid.id)
                }
            }
            Value::Label(lid) => ResolvedValue::Label(self.resolve_label(lid)),
            Value::Key(kid) => ResolvedValue::Key(self.resolve_key(kid)),
            Value::List(items) => {
                let items = Arc::unwrap_or_clone(items);
                let mut resolved = Vec::with_capacity(items.len());
                for item in items {
                    resolved.push(self.resolve(item)?);
                }
                ResolvedValue::List(resolved)
            }
            Value::Dict(map) => {
                let map = Arc::unwrap_or_clone(map);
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
                let graph = if self.always_tag_graph {
                    self.default_graph_name.clone()
                } else {
                    None
                };
                ResolvedValue::Path(Box::new(ResolvedPath {
                    nodes,
                    steps,
                    graph,
                }))
            }
            Value::ScopedPath(slot, p) => {
                let graph_name = if self.multi_graph || self.always_tag_graph {
                    Some(Arc::clone(&self.slot_entry(slot)?.name))
                } else {
                    None
                };
                let mut nodes = Vec::with_capacity(p.steps.len() + 1);
                for nid in p.nodes() {
                    nodes.push(self.resolve_scoped_node(slot, nid)?);
                }
                let mut steps = Vec::with_capacity(p.steps.len());
                for step in &p.steps {
                    steps.push(ResolvedPathStep {
                        edge_id: step.edge_id.id,
                        label: self.resolve_scoped_label(slot, step.label_id)?,
                        inverse: step.inverse,
                    });
                }
                ResolvedValue::Path(Box::new(ResolvedPath {
                    nodes,
                    steps,
                    graph: graph_name,
                }))
            }
        })
    }

    fn slot_entry(&self, slot: GraphSlot) -> Result<&'a GraphContextEntry> {
        self.graphs
            .and_then(|g| g.get(slot.index()))
            .ok_or_else(|| {
                DatabaseError::QueryExecution(format!(
                    "Invalid graph slot {} in multi-graph resolver",
                    slot.0
                ))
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

    fn resolve_scoped_node(&mut self, slot: GraphSlot, nid: NodeId) -> Result<Arc<ResolvedNode>> {
        if let Some(node) = self.scoped_nodes.get(&(slot, nid.id)) {
            return Ok(Arc::clone(node));
        }
        let catalog = &self.slot_entry(slot)?.catalog;
        let name = match catalog.get_node_name_typed(nid)? {
            Some(name) => name,
            None => NodeName::Uint64(nid.id),
        };
        let node = Arc::new(ResolvedNode { id: nid.id, name });
        self.scoped_nodes.insert((slot, nid.id), Arc::clone(&node));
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

    fn resolve_scoped_label(&mut self, slot: GraphSlot, lid: LabelId) -> Result<Arc<str>> {
        if let Some(label) = self.scoped_labels.get(&(slot, lid.id)) {
            return Ok(Arc::clone(label));
        }
        let catalog = &self.slot_entry(slot)?.catalog;
        let resolved: Arc<str> = catalog
            .get_label_name(lid)
            .unwrap_or_else(|| format!("Label({})", lid.id))
            .into();
        self.scoped_labels
            .insert((slot, lid.id), Arc::clone(&resolved));
        Ok(resolved)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{EdgeId, GraphPath, PathStep};
    use crate::workspace::GraphWorkspace;
    use crate::{Database, DatabaseConfig, Vfs};

    fn mem_db(name: &str) -> Arc<Database> {
        Arc::new(
            Database::create_with_config(
                name,
                DatabaseConfig::default()
                    .with_vfs(Vfs::memory())
                    .with_buffer_pool_bytes(16 * 4096)
                    .with_lock_file(false),
            )
            .unwrap(),
        )
    }

    #[test]
    fn test_portable_value_equality_and_canonical_ordering() {
        let ada = Value::NodeName(Arc::new(NodeName::string("Ada")));
        let alan = Value::NodeName(Arc::new(NodeName::string("Alan")));
        let ada_copy = Value::NodeName(Arc::new(NodeName::string("Ada")));
        assert_eq!(ada, ada_copy);
        assert!(ada.query_eq(&ada_copy));
        assert_eq!(ada.sort_cmp(&alan), std::cmp::Ordering::Less);

        // Same local edge ID in different graph slots are distinct!
        let e_social = Value::ScopedEdge(GraphSlot(0), EdgeId::new(0));
        let e_finance = Value::ScopedEdge(GraphSlot(1), EdgeId::new(0));
        assert_ne!(e_social, e_finance);
        assert!(!e_social.query_eq(&e_finance));
        assert_eq!(e_social.sort_cmp(&e_finance), std::cmp::Ordering::Less);

        // Same slot and same edge ID are equal even if underlying BufferManager graph_id differs.
        let e_finance_2 = Value::ScopedEdge(GraphSlot(1), EdgeId::new(0));
        assert_eq!(e_finance, e_finance_2);
    }

    #[test]
    fn test_multi_catalog_value_resolver_single_vs_multi_graph() {
        let social = mem_db("social.db");
        social
            .execute(r#"INSERT (Ada :Person), (Alan :Person), (Ada)-[:Knows]->(Alan)"#)
            .unwrap();
        let finance = mem_db("finance.db");
        finance
            .execute(r#"INSERT (Grace :Customer), (BankX :Merchant), (Grace)-[:Paid]->(BankX)"#)
            .unwrap();

        let ws = GraphWorkspace::new();
        ws.attach("social", Arc::clone(&social)).unwrap();
        ws.attach("finance", Arc::clone(&finance)).unwrap();

        // Single-graph lock set: ScopedEdge degrades to plain Edge (no @graph).
        let single_locks = ws.acquire_locks(&["social"], None).unwrap();
        let mut single_res = ValueResolver::with_graphs(social.catalog(), single_locks.entries());
        let resolved_single = single_res
            .resolve(Value::ScopedEdge(GraphSlot(0), EdgeId::new(0)))
            .unwrap();
        assert_eq!(resolved_single, ResolvedValue::Edge(0));
        drop(single_locks);

        // Multi-graph lock set: ScopedEdge carries canonical graph name, and ScopedPath resolves
        // node/label IDs from each slot's own catalog without colliding on local IDs (e.g. NodeId 1).
        let multi_locks = ws.acquire_locks(&["social", "finance"], None).unwrap();
        let slot_fin = multi_locks.slot_of("finance").unwrap();
        let slot_soc = multi_locks.slot_of("social").unwrap();
        let mut multi_res = ValueResolver::with_graphs(social.catalog(), multi_locks.entries());

        assert_eq!(
            multi_res
                .resolve(Value::ScopedEdge(slot_fin, EdgeId::new(0)))
                .unwrap(),
            ResolvedValue::ScopedEdge {
                id: 0,
                graph: Arc::from("finance"),
            }
        );

        let ada_id = social.catalog().get_node("Ada").unwrap().unwrap();
        let alan_id = social.catalog().get_node("Alan").unwrap().unwrap();
        let knows_id = social.catalog().get_label_id("Knows");
        let soc_path = GraphPath::new(
            ada_id,
            vec![PathStep {
                edge_id: EdgeId::new(0),
                label_id: knows_id,
                inverse: false,
                node_id: alan_id,
            }],
        );

        let grace_id = finance.catalog().get_node("Grace").unwrap().unwrap();
        let bank_id = finance.catalog().get_node("BankX").unwrap().unwrap();
        let paid_id = finance.catalog().get_label_id("Paid");
        let fin_path = GraphPath::new(
            grace_id,
            vec![PathStep {
                edge_id: EdgeId::new(0),
                label_id: paid_id,
                inverse: false,
                node_id: bank_id,
            }],
        );

        let ResolvedValue::Path(rp_soc) = multi_res
            .resolve(Value::ScopedPath(slot_soc, Arc::new(soc_path)))
            .unwrap()
        else {
            panic!("expected resolved path");
        };
        assert_eq!(rp_soc.graph.as_deref(), Some("social"));
        assert_eq!(rp_soc.nodes[0].name, NodeName::string("Ada"));
        assert_eq!(rp_soc.steps[0].label.as_ref(), "Knows");

        let ResolvedValue::Path(rp_fin) = multi_res
            .resolve(Value::ScopedPath(slot_fin, Arc::new(fin_path)))
            .unwrap()
        else {
            panic!("expected resolved path");
        };
        assert_eq!(rp_fin.graph.as_deref(), Some("finance"));
        assert_eq!(rp_fin.nodes[0].name, NodeName::string("Grace"));
        assert_eq!(rp_fin.steps[0].label.as_ref(), "Paid");
    }
}
