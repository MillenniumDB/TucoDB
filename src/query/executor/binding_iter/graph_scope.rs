use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::catalog::{GraphCatalog, GraphSlot, NodeId, NodeName, Value};
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id::BindingId;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::var::Var;

/// Physical scope boundary for `USE <graph>` and `GRAPH <graph> { ... }` in multi-graph queries.
///
/// Inside a `GraphScopeIter`:
/// - `ctx.catalog` and `ctx.graph_id` temporarily switch to `ctx.catalog_for(self.slot)`, so all
///   existing single-graph operators (`BGPIter`, Leapfrog, RPQs, `AssignProperties`, `Filter`,
///   `Bm25SearchScan`, etc.) run natively with zero per-row overhead.
/// - Correlated outer `input_vars` holding portable `Value::NodeName` are translated into
///   `slot`-local `Value::Node(NodeId)` via `NameNode` B+Tree on `begin()` (short-circuiting to 0
///   rows immediately if a required outer node does not exist in `slot`).
/// - Exported variables produced by `child` are normalized into portable multi-graph values
///   (`Value::Node` → `Value::NodeName`, `Value::Edge` → `Value::ScopedEdge(slot, ...)`,
///   `Value::Path` → `Value::ScopedPath(slot, ...)`) before leaving the scope.
#[derive(Debug)]
pub struct GraphScopeIter {
    slot: GraphSlot,
    graph_name: Arc<str>,
    child: Box<dyn BindingIter>,
    /// Variables bound outside this scope that enter as correlated inputs.
    input_vars: Vec<Var>,
    /// Variables produced by `child` to normalize on exit when `export_portable` is true.
    export_vars: Vec<Var>,
    export_portable: bool,
    /// Outer portable values saved during inner execution so outer operators keep portable values.
    saved_inputs: Vec<(Var, Value)>,
    /// Translated `slot`-local values installed while `child.begin`/`child.next` run.
    local_inputs: Vec<(Var, Value)>,
    /// Inner `slot`-local values of `export_vars` from the previous `next()` call, restored
    /// before the next `child.next()` so stateful inner operators (`OPTIONAL`, joins, filters)
    /// never see portable `NodeName`/`ScopedEdge` values written on export.
    saved_local_exports: Vec<(Var, Value)>,
    /// Isolated `BindingId` scratch buffer owned by this graph scope so local `NodeId`/`EdgeId`
    /// bytes (e.g., `NodeId(0)` in `finance`) never overwrite an outer graph's live `BindingId`
    /// (e.g., `NodeId(2)` in `social`) or get clobbered by `OPTIONAL`'s `fill_zeros`.
    scope_binding_id: BindingId,
    /// Per-iterator cache of `local NodeId -> Arc<NodeName>` avoiding repeated `NodeName` lookups.
    id_to_name: HashMap<u64, Arc<NodeName>>,
}

impl GraphScopeIter {
    pub fn new(
        slot: GraphSlot,
        graph_name: Arc<str>,
        child: Box<dyn BindingIter>,
        input_vars: Vec<Var>,
        export_vars: Vec<Var>,
        export_portable: bool,
    ) -> Self {
        Self {
            slot,
            graph_name,
            child,
            input_vars,
            export_vars,
            export_portable,
            saved_inputs: Vec::new(),
            local_inputs: Vec::new(),
            saved_local_exports: Vec::new(),
            scope_binding_id: BindingId::new(0),
            id_to_name: HashMap::new(),
        }
    }

    fn ensure_scope_binding_id(&mut self, ctx: &ExecutionContext) {
        if self.scope_binding_id.len() != ctx.binding_id.len() {
            self.scope_binding_id = BindingId::new(ctx.binding_id.len());
        }
    }

    fn target_catalog(&self, ctx: &ExecutionContext) -> Result<Arc<GraphCatalog>> {
        ctx.catalog_for(self.slot).cloned().ok_or_else(|| {
            DatabaseError::QueryExecution(format!(
                "Graph slot {} ('{}') is not attached to ExecutionContext",
                self.slot.0, self.graph_name
            ))
        })
    }

    fn install_local_inputs(&self, ctx: &mut ExecutionContext) {
        for (var, val) in &self.local_inputs {
            ctx.binding.set(var, val.clone());
        }
    }

    fn restore_outer_inputs(&self, ctx: &mut ExecutionContext) {
        for (var, val) in &self.saved_inputs {
            ctx.binding.set(var, val.clone());
        }
    }

    fn restore_local_exports(&self, ctx: &mut ExecutionContext) {
        for (var, val) in &self.saved_local_exports {
            ctx.binding.set(var, val.clone());
        }
    }

    fn resolve_local_node_name(
        &mut self,
        catalog: &GraphCatalog,
        nid: NodeId,
    ) -> Result<Arc<NodeName>> {
        if let Some(cached) = self.id_to_name.get(&nid.id) {
            return Ok(Arc::clone(cached));
        }
        let name = match catalog.get_node_name_typed(nid)? {
            Some(n) => Arc::new(n),
            None => Arc::new(NodeName::Uint64(nid.id)),
        };
        self.id_to_name.insert(nid.id, Arc::clone(&name));
        Ok(name)
    }

    fn portable_value(&mut self, catalog: &GraphCatalog, val: Value) -> Result<Value> {
        Ok(match val {
            Value::Node(nid) => Value::NodeName(self.resolve_local_node_name(catalog, nid)?),
            Value::Edge(eid) => Value::ScopedEdge(self.slot, eid),
            Value::Path(p) => Value::ScopedPath(self.slot, p),
            Value::List(items) => {
                let items = Arc::unwrap_or_clone(items);
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.portable_value(catalog, item)?);
                }
                Value::list(out)
            }
            Value::Dict(map) => {
                let map = Arc::unwrap_or_clone(map);
                let mut out = BTreeMap::new();
                for (k, v) in map {
                    out.insert(k, self.portable_value(catalog, v)?);
                }
                Value::dict(out)
            }
            other => other,
        })
    }
}

impl BindingIter for GraphScopeIter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.saved_inputs.clear();
        self.local_inputs.clear();
        self.saved_local_exports.clear();

        let target_catalog = self.target_catalog(ctx)?;

        // Translate correlated outer inputs from portable multi-graph values into `slot`-local IDs.
        // If an outer node does not exist in `target_catalog` (or an edge belongs to another
        // slot), keep the portable value instead of short-circuiting the entire scope: required
        // BGPs reject non-local values on their own, while inner `OPTIONAL`, `NOT EXISTS`,
        // `IS NOT NULL`, and `!=` filters remain exact.
        for var in &self.input_vars {
            let outer_val = ctx.binding.get(var).clone();
            self.saved_inputs.push((var.clone(), outer_val.clone()));

            let local_val = match outer_val {
                Value::NodeName(ref name) => match target_catalog.get_node_by_name(name)? {
                    Some(nid) => Value::Node(nid),
                    None => outer_val,
                },
                Value::ScopedEdge(eslot, eid) => {
                    if eslot == self.slot {
                        Value::Edge(eid)
                    } else {
                        outer_val
                    }
                }
                Value::Node(nid) if Arc::ptr_eq(&ctx.catalog, &target_catalog) => Value::Node(nid),
                Value::Node(nid) => {
                    // Every standalone `.db` file uses `graph_id == 0`, so always compare catalog
                    // identity via `Arc::ptr_eq` and translate foreign local NodeIds by NodeName.
                    match ctx.catalog.get_node_name_typed(nid)? {
                        Some(name) => match target_catalog.get_node_by_name(&name)? {
                            Some(local_nid) => Value::Node(local_nid),
                            None => Value::NodeName(Arc::new(name)),
                        },
                        None => Value::NodeName(Arc::new(NodeName::Uint64(nid.id))),
                    }
                }
                Value::Edge(eid) if Arc::ptr_eq(&ctx.catalog, &target_catalog) => Value::Edge(eid),
                Value::Edge(eid) => {
                    // Never pass an unscoped edge from another `.db` (also `graph_id == 0`) into
                    // `target_catalog` where it would falsely probe local edge ID `_e0`, etc.
                    Value::ScopedEdge(GraphSlot(u16::MAX), eid)
                }
                other => other,
            };
            self.local_inputs.push((var.clone(), local_val));
        }

        self.ensure_scope_binding_id(ctx);
        self.scope_binding_id.as_mut_slice().fill(0);
        self.install_local_inputs(ctx);
        let prev_gid = std::mem::replace(&mut ctx.graph_id, target_catalog.graph_id);
        let prev_cat = std::mem::replace(&mut ctx.catalog, target_catalog);
        std::mem::swap(&mut ctx.binding_id, &mut self.scope_binding_id);
        let res = self.child.begin(ctx);
        std::mem::swap(&mut ctx.binding_id, &mut self.scope_binding_id);
        ctx.catalog = prev_cat;
        ctx.graph_id = prev_gid;
        self.restore_outer_inputs(ctx);
        res
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        ctx.check_interrupted()?;

        let target_catalog = self.target_catalog(ctx)?;
        self.ensure_scope_binding_id(ctx);
        self.restore_local_exports(ctx);
        self.install_local_inputs(ctx);
        let prev_gid = std::mem::replace(&mut ctx.graph_id, target_catalog.graph_id);
        let prev_cat = std::mem::replace(&mut ctx.catalog, Arc::clone(&target_catalog));
        std::mem::swap(&mut ctx.binding_id, &mut self.scope_binding_id);
        let res = self.child.next(ctx);
        std::mem::swap(&mut ctx.binding_id, &mut self.scope_binding_id);
        ctx.catalog = prev_cat;
        ctx.graph_id = prev_gid;
        self.restore_outer_inputs(ctx);

        let has_row = res?;
        if !has_row {
            self.saved_local_exports.clear();
            return Ok(false);
        }

        if self.export_portable {
            self.saved_local_exports.clear();
            let export_vars = self.export_vars.clone();
            for var in &export_vars {
                let raw = ctx.binding.get(var).clone();
                self.saved_local_exports.push((var.clone(), raw.clone()));
                let portable = self.portable_value(&target_catalog, raw)?;
                ctx.binding.set(var, portable);
            }
        }
        Ok(true)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        // Snapshot the *current* outer inputs rather than restoring `self.saved_inputs`, which may
        // be stale if this scope was never `begin()`ed for the current outer row (e.g. a later
        // pattern in an unmatched compound `OPTIONAL { GRAPH a { ... }, GRAPH b { ... } }`).
        let live_inputs: Vec<(Var, Value)> = self
            .input_vars
            .iter()
            .map(|v| (v.clone(), ctx.binding.get(v).clone()))
            .collect();
        self.saved_local_exports.clear();
        self.ensure_scope_binding_id(ctx);
        std::mem::swap(&mut ctx.binding_id, &mut self.scope_binding_id);
        self.child.assign_nulls(ctx);
        std::mem::swap(&mut ctx.binding_id, &mut self.scope_binding_id);
        for var in &self.export_vars {
            ctx.binding.set(var, Value::Null);
        }
        for (var, val) in live_inputs {
            ctx.binding.set(&var, val);
        }
    }

    fn explain(&self) -> PlanNode {
        PlanNode::new("GraphScope")
            .with_details(self.graph_name.as_ref())
            .with_child(self.child.explain())
    }
}
