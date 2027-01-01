//! Graph-qualified expressions for multi-graph MQL (`?p@social.name`, `LABELS(?p@social)`,
//! `PROPERTIES(?p@finance)`, `_e0@finance`, `Ada@social.name`).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::catalog::{EdgeId, GraphCatalog, GraphSlot, KeyId, NodeId, Value};
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::expr::BindingExpr;
use crate::storage::bplus_tree::Record;
use crate::workspace::format_graph_ref;

fn get_slot_catalog<'a>(
    ctx: &'a ExecutionContext,
    slot: GraphSlot,
    graph_name: &str,
) -> Result<&'a Arc<GraphCatalog>> {
    ctx.catalog_for(slot).ok_or_else(|| {
        DatabaseError::QueryExecution(format!(
            "Graph slot {} ('{}') is not attached to ExecutionContext",
            slot.0, graph_name
        ))
    })
}

/// Resolves an evaluated `Value` to either a `NodeId` or `EdgeId` inside `catalog` (at `slot`),
/// returning `Ok(None)` when the entity is null, absent from `slot`, or belongs to another graph.
enum ResolvedSlotEntity {
    Node(NodeId),
    Edge(EdgeId),
}

fn resolve_entity_in_slot(
    ctx: &ExecutionContext,
    val: &Value,
    slot: GraphSlot,
    catalog: &Arc<GraphCatalog>,
) -> Result<Option<ResolvedSlotEntity>> {
    match val {
        Value::NodeName(name) => Ok(catalog
            .get_node_by_name(name)?
            .map(ResolvedSlotEntity::Node)),
        Value::Node(nid) if Arc::ptr_eq(&ctx.catalog, catalog) => {
            Ok(Some(ResolvedSlotEntity::Node(*nid)))
        }
        Value::Node(nid) => {
            // Every standalone `.db` uses `graph_id == 0`, so never trust `nid.graph_id` across
            // different `GraphCatalog` instances—always translate through `NodeName`.
            let Some(name) = ctx.catalog.get_node_name_typed(*nid)? else {
                return Ok(None);
            };
            Ok(catalog
                .get_node_by_name(&name)?
                .map(ResolvedSlotEntity::Node))
        }
        Value::ScopedEdge(eslot, eid) if *eslot == slot => Ok(Some(ResolvedSlotEntity::Edge(*eid))),
        Value::Edge(eid) if Arc::ptr_eq(&ctx.catalog, catalog) => {
            Ok(Some(ResolvedSlotEntity::Edge(*eid)))
        }
        _ => Ok(None),
    }
}

/// Evaluates `?p@social.name`, `?tx@finance.amount`, or `Ada@social.name`.
#[derive(Debug)]
pub struct ScopedPropertyExpr {
    pub target: Box<dyn BindingExpr>,
    pub slot: GraphSlot,
    pub graph_name: Arc<str>,
    pub key_name: String,
}

impl ScopedPropertyExpr {
    pub fn new(
        target: Box<dyn BindingExpr>,
        slot: GraphSlot,
        graph_name: Arc<str>,
        key_name: impl Into<String>,
    ) -> Self {
        Self {
            target,
            slot,
            graph_name,
            key_name: key_name.into(),
        }
    }
}

impl fmt::Display for ScopedPropertyExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}@{}.{}",
            self.target,
            format_graph_ref(&self.graph_name),
            self.key_name
        )
    }
}

impl BindingExpr for ScopedPropertyExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let catalog = get_slot_catalog(ctx, self.slot, &self.graph_name)?;
        let key_id: KeyId = catalog.get_key_id(&self.key_name);
        if !key_id.is_valid() {
            return Ok(Cow::Owned(Value::Null));
        }

        let target_val = self.target.eval(ctx)?;
        let Some(entity) = resolve_entity_in_slot(ctx, &target_val, self.slot, catalog)? else {
            return Ok(Cow::Owned(Value::Null));
        };

        let (id_bytes, is_edge) = match entity {
            ResolvedSlotEntity::Node(nid) => (nid.to_6_bytes(), false),
            ResolvedSlotEntity::Edge(eid) => (eid.to_6_bytes(), true),
        };

        let mut min = [0u8; 19];
        let mut max = [0xFFu8; 19];
        min[0..6].copy_from_slice(&id_bytes);
        min[6..10].copy_from_slice(&key_id.to_4_bytes());
        max[0..6].copy_from_slice(&id_bytes);
        max[6..10].copy_from_slice(&key_id.to_4_bytes());

        let tree = if is_edge {
            &catalog.edge_key_value
        } else {
            &catalog.node_key_value
        };
        let mut it = tree.get_range(&Record::new(min), &Record::new(max))?;
        if let Some(rec_res) = it.next() {
            let rec = rec_res?;
            let val_rec = Record::<9>::from_slice(&rec[10..19]);
            let val = catalog.decode_property_value(key_id, is_edge, &val_rec)?;
            Ok(Cow::Owned(val))
        } else {
            Ok(Cow::Owned(Value::Null))
        }
    }
}

/// Evaluates `LABELS(?p@social)` or `LABELS(Ada@social)`: returns a sorted `Value::List` of label
/// strings (empty `[]` if the node exists in `slot` with no labels), or `Value::Null` if absent.
#[derive(Debug)]
pub struct ScopedLabelsExpr {
    pub target: Box<dyn BindingExpr>,
    pub slot: GraphSlot,
    pub graph_name: Arc<str>,
}

impl ScopedLabelsExpr {
    pub fn new(target: Box<dyn BindingExpr>, slot: GraphSlot, graph_name: Arc<str>) -> Self {
        Self {
            target,
            slot,
            graph_name,
        }
    }
}

impl fmt::Display for ScopedLabelsExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "LABELS({}@{})",
            self.target,
            format_graph_ref(&self.graph_name)
        )
    }
}

impl BindingExpr for ScopedLabelsExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let catalog = get_slot_catalog(ctx, self.slot, &self.graph_name)?;
        let target_val = self.target.eval(ctx)?;
        let Some(entity) = resolve_entity_in_slot(ctx, &target_val, self.slot, catalog)? else {
            return Ok(Cow::Owned(Value::Null));
        };

        match entity {
            ResolvedSlotEntity::Node(nid) => {
                let mut labels = catalog.get_node_labels(nid)?;
                labels.sort();
                Ok(Cow::Owned(Value::List(
                    labels.into_iter().map(Value::string).collect(),
                )))
            }
            ResolvedSlotEntity::Edge(eid) => match catalog.get_edge_label(eid)? {
                Some(label) => Ok(Cow::Owned(Value::List(vec![Value::string(label)]))),
                None => Ok(Cow::Owned(Value::Null)),
            },
        }
    }
}

/// Evaluates `PROPERTIES(?p@finance)` or `PROPERTIES(?tx@finance)`: returns a `Value::Dict`
/// (empty `{}` if present with no properties), or `Value::Null` if absent from `slot`.
#[derive(Debug)]
pub struct ScopedPropertiesExpr {
    pub target: Box<dyn BindingExpr>,
    pub slot: GraphSlot,
    pub graph_name: Arc<str>,
}

impl ScopedPropertiesExpr {
    pub fn new(target: Box<dyn BindingExpr>, slot: GraphSlot, graph_name: Arc<str>) -> Self {
        Self {
            target,
            slot,
            graph_name,
        }
    }
}

impl fmt::Display for ScopedPropertiesExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "PROPERTIES({}@{})",
            self.target,
            format_graph_ref(&self.graph_name)
        )
    }
}

impl BindingExpr for ScopedPropertiesExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let catalog = get_slot_catalog(ctx, self.slot, &self.graph_name)?;
        let target_val = self.target.eval(ctx)?;
        let Some(entity) = resolve_entity_in_slot(ctx, &target_val, self.slot, catalog)? else {
            return Ok(Cow::Owned(Value::Null));
        };

        match entity {
            ResolvedSlotEntity::Node(nid) => {
                let props: BTreeMap<String, Value> = catalog.get_node_properties(nid)?;
                Ok(Cow::Owned(Value::Dict(props)))
            }
            ResolvedSlotEntity::Edge(eid) => {
                let props: BTreeMap<String, Value> = catalog.get_edge_properties(eid)?;
                Ok(Cow::Owned(Value::Dict(props)))
            }
        }
    }
}

/// Evaluates a qualified fixed edge literal (`_e0@finance`) into `Value::ScopedEdge(slot, eid)`.
#[derive(Debug)]
pub struct ScopedEdgeLiteralExpr {
    pub slot: GraphSlot,
    pub graph_name: Arc<str>,
    pub edge_id: u64,
}

impl ScopedEdgeLiteralExpr {
    pub fn new(slot: GraphSlot, graph_name: Arc<str>, edge_id: u64) -> Self {
        Self {
            slot,
            graph_name,
            edge_id,
        }
    }
}

impl fmt::Display for ScopedEdgeLiteralExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "_e{}@{}",
            self.edge_id,
            format_graph_ref(&self.graph_name)
        )
    }
}

impl BindingExpr for ScopedEdgeLiteralExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let gid = ctx.catalog_for(self.slot).map_or(0, |cat| cat.graph_id);
        Ok(Cow::Owned(Value::ScopedEdge(
            self.slot,
            EdgeId::new(self.edge_id, gid),
        )))
    }
}
