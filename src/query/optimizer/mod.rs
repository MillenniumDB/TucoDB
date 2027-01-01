pub mod join_order;
pub mod plan;
pub mod plans;
pub mod rewriter;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::catalog::stats::IndexTarget;
use crate::catalog::{GraphCatalog, GraphSlot, NodeName, Value};
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::ProfiledBindingIdIter;
use crate::query::executor::binding_iter::assign_properties::PropertyRequest;
use crate::query::executor::binding_iter::{
    AssignProperties, BGPIter, BindingIter, Bm25SearchScan, CorrelatedApplyIter, DescribeIter,
    DistinctHash, EmptyBindingIter, ExprEvaluator, Filter, GraphScopeIter, HashGroupBy, HashJoin,
    HashJoinKind, IndexLeftOuterJoin, IndexNestedLoopJoin, OrderBy, OrderedPropertyScan,
    PhysicalAggregate, ProcedureRows, ProfiledBindingIter, SemiAntiJoin, ShowBm25IndexesIter,
    ShowIndexesIter, ShowTextIndexesIter, SingleResultBindingIter, Slice, TensorTopKScan, TopK,
    UnionIter,
};
use crate::query::expr::{
    AddExpr, AndExpr, BindingExpr, Bm25IndexArg, Bm25ScoreExpr, CoalesceExpr, ConstantExpr,
    DictExpr, DivExpr, EditDistanceExpr, EditDistanceMetric, EqExpr, ExistsExpr, GtExpr, GteExpr,
    LabelsExpr, LenExpr, ListExpr, LtExpr, LteExpr, ModExpr, MulExpr, NormalizeExpr, NormalizeForm,
    NotEqExpr, NotExpr, OrExpr, ParamExpr, PropertiesExpr, RegexExpr, ScopedEdgeLiteralExpr,
    ScopedLabelsExpr, ScopedPropertiesExpr, ScopedPropertyExpr, StrExpr, SubExpr,
    TensorDistanceExpr, TensorPropDistanceExpr, TensorQueryArg, VarExpr, compile_regex,
};
use crate::query::logical::expr::{AggregateKind, DerivedExpr, LogicalExpr};
use crate::query::logical::graph::{GraphRef, op_is_self_contained_in_slot, resolve_ref_to_slot};
use crate::query::logical::op::{DescribeTarget, Op};
use crate::query::logical::pattern::VarOr;
pub use crate::query::optimizer::join_order::{GreedyOptimizer, LeapfrogOptimizer};
pub use crate::query::optimizer::plan::Plan;
use crate::query::optimizer::plans::property_eq::equality_value_ranges;
use crate::query::optimizer::plans::{
    DisjointNodePlan, EdgePlan, EdgePropertyPlan, EdgePropertyRangePlan, LeapfrogPlan,
    NodeLabelPlan, NodePropertyPlan, NodePropertyRangePlan, PathPlan, TensorExactPlan,
};
pub use crate::query::optimizer::rewriter::rewrite_logical_plan;
use crate::query::params::Params;
use crate::query::procedures::{ArgExpr, CallArgs, Run};
use crate::query::var::{Var, VarManager, VarType};
use crate::workspace::GraphContextEntry;

type PreparedOrderCriteria = (Box<dyn BindingIter>, Vec<(Var, bool)>);

/// Maximum level of inspection performed on a `VarType::Path` variable across a query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PathVarUsage {
    /// Bound by a `PathPattern` but never read anywhere downstream.
    Unused,
    /// Only inspected for nullness (`COUNT(?p)` non-distinct, `?p IS NULL`, `?p IS NOT NULL`).
    ExistenceOnly,
    /// Full `Value::Path` content is required.
    Full,
}

/// Variables and derived expressions demanded by an enclosing `Op::Return` projection,
/// used to compact `OrderBy` and `TopK` materialization to only live variable slots.
#[derive(Debug, Clone)]
struct ProjectionDemand {
    vars: HashSet<Var>,
    derived: Vec<DerivedExpr>,
}

/// Extracted operands of a `BM25_SCORE` rewrite candidate (top-k or threshold).
struct Bm25ScoreParts<'a> {
    /// The pattern below the score `LET`: a single-node BGP, optionally preceded by
    /// `LET` on `UnitTable`.
    inner_op: &'a Op,
    /// The `LET` variable holding the score, when the query binds one.
    score_var: Option<Var>,
    object: &'a LogicalExpr,
    index_name: &'a LogicalExpr,
    query: &'a LogicalExpr,
    k1: Option<&'a LogicalExpr>,
    b: Option<&'a LogicalExpr>,
}

/// Translates a logical query operator `Op` into a physical Volcano iterator pipeline `BindingIter`.
pub struct Optimizer {
    catalog: Arc<GraphCatalog>,
    var_manager: VarManager,
    safe_assigned_vars: HashSet<Var>,
    pending_properties: Vec<PropertyRequest>,
    assigned_properties: HashSet<(Var, String)>,
    property_var_cache: HashMap<(Var, String), Var>,
    pending_labels: Vec<(Var, Var)>,
    assigned_labels: HashSet<Var>,
    labels_var_cache: HashMap<Var, Var>,
    pending_entity_properties: Vec<(Var, Var)>,
    assigned_entity_properties: HashSet<Var>,
    entity_properties_var_cache: HashMap<Var, Var>,
    /// Anonymous variables referenced outside a single BGP (in expressions, updates, or
    /// multiple BGPs). Any anonymous var not in this set can skip `ctx.binding` materialization.
    referenced_anon_vars: Option<HashSet<Var>>,
    /// Per-query usage classification for `VarType::Path` variables (`None` = conservative `Full`).
    path_var_usage: Option<HashMap<Var, PathVarUsage>>,
    /// Multi-graph execution slots indexed by [`GraphSlot`] (`None` for single-graph queries).
    graphs: Option<Arc<Vec<GraphContextEntry>>>,
    /// Maps canonical graph names, aliases, and `$param` strings (`"$src"`) to their [`GraphSlot`].
    ref_to_slot: HashMap<String, GraphSlot>,
    /// Slot for `"default"` / ambient default graph, if configured.
    default_slot: Option<GraphSlot>,
    /// Active [`GraphSlot`] when lowering inside an `Op::GraphScope`.
    active_slot: Option<GraphSlot>,
    /// `true` while lowering inside a self-contained single-graph subtree wrapped by `GraphScopeIter`.
    inside_graph_scope: bool,
    /// Downstream variable demand from an immediate `Op::Return` parent for `Op::OrderBy`/`Op::TopK`.
    return_projection_demand: Option<ProjectionDemand>,
    profile: bool,
}

impl Optimizer {
    pub fn new(catalog: Arc<GraphCatalog>, var_manager: VarManager) -> Self {
        Self {
            catalog,
            var_manager,
            safe_assigned_vars: HashSet::new(),
            pending_properties: Vec::new(),
            assigned_properties: HashSet::new(),
            property_var_cache: HashMap::new(),
            pending_labels: Vec::new(),
            assigned_labels: HashSet::new(),
            labels_var_cache: HashMap::new(),
            pending_entity_properties: Vec::new(),
            assigned_entity_properties: HashSet::new(),
            entity_properties_var_cache: HashMap::new(),
            referenced_anon_vars: None,
            path_var_usage: None,
            graphs: None,
            ref_to_slot: HashMap::new(),
            default_slot: None,
            active_slot: None,
            inside_graph_scope: false,
            return_projection_demand: None,
            profile: false,
        }
    }

    /// Creates an optimizer configured for multi-graph (or workspace-scoped) execution.
    pub fn with_graphs(
        catalog: Arc<GraphCatalog>,
        var_manager: VarManager,
        graphs: Arc<Vec<GraphContextEntry>>,
        ref_to_slot: HashMap<String, GraphSlot>,
        default_slot: Option<GraphSlot>,
    ) -> Self {
        let mut opt = Self::new(catalog, var_manager);
        opt.graphs = Some(graphs);
        opt.ref_to_slot = ref_to_slot;
        opt.default_slot = default_slot;
        opt.active_slot = default_slot;
        opt
    }

    #[inline]
    fn is_multi_graph(&self) -> bool {
        self.graphs.as_ref().is_some_and(|g| g.len() > 1)
    }

    fn resolve_graph_slot(
        &self,
        gref: &GraphRef,
        resolved_name: Option<&str>,
    ) -> Result<(GraphSlot, Arc<str>, Arc<GraphCatalog>)> {
        let slot = resolve_ref_to_slot(gref, &self.ref_to_slot, self.default_slot)
            .or_else(|| resolved_name.and_then(|rn| self.ref_to_slot.get(rn).copied()))
            .ok_or_else(|| {
                DatabaseError::QueryExecution(format!(
                    "Graph '{}' is not attached to this workspace/query",
                    gref
                ))
            })?;
        let graphs = self.graphs.as_ref().ok_or_else(|| {
            DatabaseError::QueryExecution("Multi-graph execution requires a GraphWorkspace".into())
        })?;
        let entry = graphs.get(slot.index()).ok_or_else(|| {
            DatabaseError::QueryExecution(format!("Invalid graph slot {}", slot.0))
        })?;
        Ok((slot, Arc::clone(&entry.name), Arc::clone(&entry.catalog)))
    }

    fn path_var_usage(&self, var: &Var) -> PathVarUsage {
        match &self.path_var_usage {
            Some(map) => map.get(var).copied().unwrap_or(PathVarUsage::Unused),
            None => PathVarUsage::Full,
        }
    }

    fn wrap_iter(&self, iter: Box<dyn BindingIter>) -> Box<dyn BindingIter> {
        if self.profile {
            Box::new(ProfiledBindingIter::new(iter))
        } else {
            iter
        }
    }

    /// Translates `op` into a physical plan where every operator is wrapped with
    /// runtime profiling instrumentation (for `EXPLAIN ANALYZE`).
    pub fn optimize_profiled(&mut self, op: &Op) -> Result<Box<dyn BindingIter>> {
        self.optimize_profiled_with_params(op, &Params::new())
    }

    /// Translates `op` with logical rewrites using `params` and profiling enabled.
    pub fn optimize_profiled_with_params(
        &mut self,
        op: &Op,
        params: &Params,
    ) -> Result<Box<dyn BindingIter>> {
        let prev = self.profile;
        self.profile = true;
        let res = self.optimize_with_params(op, params);
        self.profile = prev;
        res
    }

    /// Runs logical rewrites with `params` and then builds the physical iterator pipeline.
    pub fn optimize_with_params(
        &mut self,
        op: &Op,
        params: &Params,
    ) -> Result<Box<dyn BindingIter>> {
        let rewritten = rewrite_logical_plan(op.clone(), params);
        let prev_ref = self.referenced_anon_vars.take();
        let prev_path_usage = self.path_var_usage.take();
        self.referenced_anon_vars = collect_referenced_anon_vars(&rewritten);
        self.path_var_usage = collect_path_var_usage(&rewritten);
        let res = self.optimize_inner(&rewritten);
        self.referenced_anon_vars = prev_ref;
        self.path_var_usage = prev_path_usage;
        res
    }

    pub fn catalog(&self) -> &Arc<GraphCatalog> {
        &self.catalog
    }

    pub fn var_manager(&self) -> &VarManager {
        &self.var_manager
    }

    pub fn var_manager_mut(&mut self) -> &mut VarManager {
        &mut self.var_manager
    }

    pub fn create_context(&self) -> ExecutionContext {
        let ctx = self.var_manager.create_context(self.catalog.clone());
        match &self.graphs {
            Some(g) => ctx.with_graphs(Arc::clone(g)),
            None => ctx,
        }
    }

    pub fn get_property_var(&self, var: &Var, key: &str) -> Option<&Var> {
        self.property_var_cache.get(&(var.clone(), key.to_string()))
    }

    pub fn get_or_create_property_var(&mut self, var: Var, key: &str) -> Var {
        if let Some(pv) = self.property_var_cache.get(&(var.clone(), key.to_string())) {
            return pv.clone();
        }
        let prop_var_name = format!("{}.{}", var.name, key);
        let prop_var = self.var_manager.create_var(prop_var_name, VarType::Value);
        self.property_var_cache
            .insert((var, key.to_string()), prop_var.clone());
        prop_var
    }

    pub fn request_property(&mut self, var: Var, key: &str) -> Var {
        let prop_var = self.get_or_create_property_var(var.clone(), key);
        if self
            .assigned_properties
            .insert((var.clone(), key.to_string()))
        {
            self.pending_properties.push(PropertyRequest::new(
                var,
                key.to_string(),
                prop_var.clone(),
            ));
        }
        prop_var
    }

    pub fn get_labels_var(&self, var: &Var) -> Option<&Var> {
        self.labels_var_cache.get(var)
    }

    pub fn get_or_create_labels_var(&mut self, var: Var) -> Var {
        if let Some(lv) = self.labels_var_cache.get(&var) {
            return lv.clone();
        }
        let labels_var_name = format!(".LABELS({})", var);
        let labels_var = self
            .var_manager
            .get_or_create_var(&labels_var_name, VarType::Variant);
        self.labels_var_cache.insert(var, labels_var.clone());
        labels_var
    }

    pub fn request_labels(&mut self, var: Var) -> Var {
        let labels_var = self.get_or_create_labels_var(var.clone());
        if self.assigned_labels.insert(var.clone()) {
            self.pending_labels.push((var, labels_var.clone()));
        }
        labels_var
    }

    pub fn get_entity_properties_var(&self, var: &Var) -> Option<&Var> {
        self.entity_properties_var_cache.get(var)
    }

    pub fn get_or_create_entity_properties_var(&mut self, var: Var) -> Var {
        if let Some(pv) = self.entity_properties_var_cache.get(&var) {
            return pv.clone();
        }
        let props_var_name = format!(".PROPERTIES({})", var);
        let props_var = self
            .var_manager
            .get_or_create_var(&props_var_name, VarType::Variant);
        self.entity_properties_var_cache
            .insert(var, props_var.clone());
        props_var
    }

    pub fn request_entity_properties(&mut self, var: Var) -> Var {
        let props_var = self.get_or_create_entity_properties_var(var.clone());
        if self.assigned_entity_properties.insert(var.clone()) {
            self.pending_entity_properties
                .push((var, props_var.clone()));
        }
        props_var
    }

    fn take_pending_derived_evals(&mut self) -> Vec<(Var, Box<dyn BindingExpr>)> {
        let mut evals: Vec<(Var, Box<dyn BindingExpr>)> = std::mem::take(&mut self.pending_labels)
            .into_iter()
            .map(|(entity_var, target_var)| {
                let expr: Box<dyn BindingExpr> =
                    Box::new(LabelsExpr::new(Box::new(VarExpr::new(entity_var))));
                (target_var, expr)
            })
            .collect();

        evals.extend(
            std::mem::take(&mut self.pending_entity_properties)
                .into_iter()
                .map(|(entity_var, target_var)| {
                    let expr: Box<dyn BindingExpr> =
                        Box::new(PropertiesExpr::new(Box::new(VarExpr::new(entity_var))));
                    (target_var, expr)
                }),
        );

        evals
    }

    pub fn apply_pending_properties(
        &mut self,
        child: Box<dyn BindingIter>,
    ) -> Box<dyn BindingIter> {
        let current = if self.pending_properties.is_empty() {
            child
        } else {
            let reqs = std::mem::take(&mut self.pending_properties);
            self.wrap_iter(Box::new(AssignProperties::new(child, reqs)))
        };

        let derived_evals = self.take_pending_derived_evals();
        if derived_evals.is_empty() {
            current
        } else {
            self.wrap_iter(Box::new(ExprEvaluator::new(current, derived_evals)))
        }
    }

    pub fn lower_expr(&mut self, expr: &LogicalExpr) -> Result<Box<dyn BindingExpr>> {
        match expr {
            LogicalExpr::Var(v) => Ok(Box::new(VarExpr::new(v.clone()))),
            LogicalExpr::Param(name) => Ok(Box::new(ParamExpr::new(name.clone()))),
            LogicalExpr::Property { var, key } => {
                if self.is_multi_graph()
                    && !self.inside_graph_scope
                    && let Some(slot) = self.active_slot
                    && let Some(entry) = self.graphs.as_ref().and_then(|g| g.get(slot.index()))
                {
                    return Ok(Box::new(ScopedPropertyExpr::new(
                        Box::new(VarExpr::new(var.clone())),
                        slot,
                        Arc::clone(&entry.name),
                        key.clone(),
                    )));
                }
                let prop_var = self.request_property(var.clone(), key);
                Ok(Box::new(VarExpr::new(prop_var)))
            }
            LogicalExpr::Qualified { target, graph } => {
                let (slot, gname, _) = self.resolve_graph_slot(graph, None)?;
                if let LogicalExpr::Literal(Value::Edge(eid)) = target.as_ref() {
                    return Ok(Box::new(ScopedEdgeLiteralExpr::new(slot, gname, eid.id)));
                }
                self.lower_expr(target)
            }
            LogicalExpr::QualifiedProperty { target, graph, key } => {
                let (slot, gname, _) = self.resolve_graph_slot(graph, None)?;
                let target_expr = self.lower_expr(target)?;
                Ok(Box::new(ScopedPropertyExpr::new(
                    target_expr,
                    slot,
                    gname,
                    key.clone(),
                )))
            }
            LogicalExpr::Labels(inner) => {
                if let LogicalExpr::Qualified { target, graph } = inner.as_ref() {
                    let (slot, gname, _) = self.resolve_graph_slot(graph, None)?;
                    Ok(Box::new(ScopedLabelsExpr::new(
                        self.lower_expr(target)?,
                        slot,
                        gname,
                    )))
                } else if self.is_multi_graph()
                    && !self.inside_graph_scope
                    && let Some(slot) = self.active_slot
                    && let Some(entry) = self.graphs.as_ref().and_then(|g| g.get(slot.index()))
                {
                    let gname = Arc::clone(&entry.name);
                    Ok(Box::new(ScopedLabelsExpr::new(
                        self.lower_expr(inner)?,
                        slot,
                        gname,
                    )))
                } else if let LogicalExpr::Var(var) = inner.as_ref() {
                    let labels_var = self.request_labels(var.clone());
                    Ok(Box::new(VarExpr::new(labels_var)))
                } else {
                    Ok(Box::new(LabelsExpr::new(self.lower_expr(inner)?)))
                }
            }
            LogicalExpr::Properties(inner) => {
                if let LogicalExpr::Qualified { target, graph } = inner.as_ref() {
                    let (slot, gname, _) = self.resolve_graph_slot(graph, None)?;
                    Ok(Box::new(ScopedPropertiesExpr::new(
                        self.lower_expr(target)?,
                        slot,
                        gname,
                    )))
                } else if self.is_multi_graph()
                    && !self.inside_graph_scope
                    && let Some(slot) = self.active_slot
                    && let Some(entry) = self.graphs.as_ref().and_then(|g| g.get(slot.index()))
                {
                    let gname = Arc::clone(&entry.name);
                    Ok(Box::new(ScopedPropertiesExpr::new(
                        self.lower_expr(inner)?,
                        slot,
                        gname,
                    )))
                } else if let LogicalExpr::Var(var) = inner.as_ref() {
                    let props_var = self.request_entity_properties(var.clone());
                    Ok(Box::new(VarExpr::new(props_var)))
                } else {
                    Ok(Box::new(PropertiesExpr::new(self.lower_expr(inner)?)))
                }
            }
            LogicalExpr::Str {
                expr,
                include_edges,
            } => {
                let inner = self.lower_expr(expr)?;
                let inc = include_edges
                    .as_deref()
                    .map(|e| self.lower_expr(e))
                    .transpose()?;
                Ok(Box::new(StrExpr::with_include_edges(inner, inc)))
            }
            LogicalExpr::Len(inner) => Ok(Box::new(LenExpr::new(self.lower_expr(inner)?))),
            LogicalExpr::Normalize { expr, form } => {
                let inner = self.lower_expr(expr)?;
                match form.as_deref() {
                    None => Ok(Box::new(NormalizeExpr::new(inner))),
                    Some(LogicalExpr::Literal(Value::String(f))) => {
                        let parsed = NormalizeForm::parse(f)
                            .map_err(crate::error::DatabaseError::QueryExecution)?;
                        Ok(Box::new(NormalizeExpr::fixed(inner, parsed, true)))
                    }
                    Some(f_expr) => Ok(Box::new(NormalizeExpr::dynamic(
                        inner,
                        self.lower_expr(f_expr)?,
                    ))),
                }
            }
            LogicalExpr::EditDistance { lhs, rhs, metric } => {
                let l_expr = self.lower_expr(lhs)?;
                let r_expr = self.lower_expr(rhs)?;
                match metric.as_deref() {
                    None => Ok(Box::new(EditDistanceExpr::new(l_expr, r_expr))),
                    Some(LogicalExpr::Literal(Value::String(m))) => {
                        let parsed = EditDistanceMetric::parse(m)
                            .map_err(crate::error::DatabaseError::QueryExecution)?;
                        Ok(Box::new(EditDistanceExpr::fixed(
                            l_expr, r_expr, parsed, true,
                        )))
                    }
                    Some(m_expr) => Ok(Box::new(EditDistanceExpr::dynamic(
                        l_expr,
                        r_expr,
                        self.lower_expr(m_expr)?,
                    ))),
                }
            }
            LogicalExpr::TensorDistance { metric, lhs, rhs } => {
                // Zero-materialization fast path: if one or both sides are tensor property accesses,
                // evaluate directly against the tensor stores without allocating 12KB+ Vecs.
                // Disabled in the outer multi-graph layer where entities are portable `NodeName` /
                // `ScopedEdge` and must resolve via `ScopedPropertyExpr`.
                let allow_local_prop_fast_path =
                    !(self.is_multi_graph() && !self.inside_graph_scope);
                let lhs_tensor_prop = if allow_local_prop_fast_path {
                    match lhs.as_ref() {
                        LogicalExpr::Property { var, key } if self.catalog.is_tensor_key(key) => {
                            Some((var.clone(), key.clone()))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                let rhs_tensor_prop = if allow_local_prop_fast_path {
                    match rhs.as_ref() {
                        LogicalExpr::Property { var, key } if self.catalog.is_tensor_key(key) => {
                            Some((var.clone(), key.clone()))
                        }
                        _ => None,
                    }
                } else {
                    None
                };

                match (lhs_tensor_prop, rhs_tensor_prop) {
                    (Some((l_var, l_key)), Some((r_var, r_key))) => {
                        Ok(Box::new(TensorPropDistanceExpr::new(
                            *metric,
                            TensorQueryArg::Property {
                                entity_var: l_var,
                                key_name: l_key,
                            },
                            r_var,
                            r_key,
                        )))
                    }
                    (None, Some((r_var, r_key))) => {
                        let q_expr = self.lower_expr(lhs)?;
                        Ok(Box::new(TensorPropDistanceExpr::new(
                            *metric,
                            TensorQueryArg::Expr(q_expr),
                            r_var,
                            r_key,
                        )))
                    }
                    (Some((l_var, l_key)), None) => {
                        // All tensor metrics are symmetric: d(a, b) == d(b, a)
                        let q_expr = self.lower_expr(rhs)?;
                        Ok(Box::new(TensorPropDistanceExpr::new(
                            *metric,
                            TensorQueryArg::Expr(q_expr),
                            l_var,
                            l_key,
                        )))
                    }
                    (None, None) => Ok(Box::new(TensorDistanceExpr::new(
                        *metric,
                        self.lower_expr(lhs)?,
                        self.lower_expr(rhs)?,
                    ))),
                }
            }
            LogicalExpr::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } => {
                let (obj_expr, target_catalog, target_slot) =
                    if let LogicalExpr::Qualified { target, graph } = object.as_ref() {
                        let (slot, _, cat) = self.resolve_graph_slot(graph, None)?;
                        (self.lower_expr(target)?, cat, Some(slot))
                    } else if self.is_multi_graph()
                        && !self.inside_graph_scope
                        && let Some(slot) = self.active_slot
                    {
                        (self.lower_expr(object)?, self.catalog.clone(), Some(slot))
                    } else {
                        (self.lower_expr(object)?, self.catalog.clone(), None)
                    };
                // A literal index name resolves at plan time so a typo errors immediately
                // (same message as CALL BM25_SEARCH); dynamic names resolve per row.
                let index_arg = match index_name.as_ref() {
                    LogicalExpr::Literal(Value::String(name)) => {
                        let Some((meta, idx)) = target_catalog.get_bm25_index(name) else {
                            return Err(DatabaseError::QueryExecution(format!(
                                "BM25 index \"{}\" does not exist",
                                name
                            )));
                        };
                        Bm25IndexArg::Fixed {
                            name: name.to_string(),
                            target: meta.target,
                            property_key: meta.key_or_label.clone(),
                            index: idx,
                        }
                    }
                    _ => Bm25IndexArg::Dynamic(self.lower_expr(index_name)?),
                };
                let expr = Bm25ScoreExpr::new(
                    obj_expr,
                    index_arg,
                    self.lower_expr(query)?,
                    k1.as_ref().map(|e| self.lower_expr(e)).transpose()?,
                    b.as_ref().map(|e| self.lower_expr(e)).transpose()?,
                );
                Ok(Box::new(match target_slot {
                    Some(slot) => expr.with_graph_slot(slot),
                    None => expr,
                }))
            }
            LogicalExpr::Regex {
                text,
                pattern,
                flags,
            } => {
                let text_expr = self.lower_expr(text)?;
                match (pattern.as_ref(), flags.as_deref()) {
                    (LogicalExpr::Literal(Value::String(pat)), None) => {
                        let compiled = compile_regex(pat, "")
                            .map_err(crate::error::DatabaseError::QueryExecution)?;
                        Ok(Box::new(RegexExpr::compiled(
                            text_expr,
                            pat.to_string(),
                            None,
                            compiled,
                        )))
                    }
                    (
                        LogicalExpr::Literal(Value::String(pat)),
                        Some(LogicalExpr::Literal(Value::String(fl))),
                    ) => {
                        let compiled = compile_regex(pat, fl)
                            .map_err(crate::error::DatabaseError::QueryExecution)?;
                        Ok(Box::new(RegexExpr::compiled(
                            text_expr,
                            pat.to_string(),
                            Some(fl.to_string()),
                            compiled,
                        )))
                    }
                    _ => {
                        let pat_expr = self.lower_expr(pattern)?;
                        let fl_expr = flags.as_deref().map(|f| self.lower_expr(f)).transpose()?;
                        Ok(Box::new(RegexExpr::dynamic(text_expr, pat_expr, fl_expr)))
                    }
                }
            }
            LogicalExpr::Literal(val) => {
                // In the outer multi-graph layer (outside any single-graph GraphScopeIter),
                // nodes are represented as portable `Value::NodeName` rather than local `NodeId`,
                // so convert fixed node literals to match `==` / ordering comparisons.
                if self.is_multi_graph()
                    && !self.inside_graph_scope
                    && let Value::Node(nid) = val
                {
                    let name = self
                        .catalog
                        .get_node_name_typed(*nid)?
                        .unwrap_or(NodeName::Uint64(nid.id));
                    return Ok(Box::new(ConstantExpr::new(Value::NodeName(Arc::new(name)))));
                }
                Ok(Box::new(ConstantExpr::new(val.clone())))
            }
            LogicalExpr::List(items) => {
                let lowered = items
                    .iter()
                    .map(|e| self.lower_expr(e))
                    .collect::<Result<Vec<_>>>()?;
                Ok(Box::new(ListExpr::new(lowered)))
            }
            LogicalExpr::Dict(entries) => {
                let lowered = entries
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), self.lower_expr(v)?)))
                    .collect::<Result<Vec<_>>>()?;
                Ok(Box::new(DictExpr::new(lowered)))
            }
            LogicalExpr::Coalesce(args) => {
                let lowered = args
                    .iter()
                    .map(|e| self.lower_expr(e))
                    .collect::<Result<Vec<_>>>()?;
                Ok(Box::new(CoalesceExpr::new(lowered)))
            }
            LogicalExpr::Eq(l, r) => Ok(Box::new(EqExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::Neq(l, r) => Ok(Box::new(NotEqExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::Lt(l, r) => Ok(Box::new(LtExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::Lte(l, r) => Ok(Box::new(LteExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::Gt(l, r) => Ok(Box::new(GtExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::Gte(l, r) => Ok(Box::new(GteExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::And(l, r) => Ok(Box::new(AndExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::Or(l, r) => Ok(Box::new(OrExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::Not(e) => Ok(Box::new(NotExpr::new(self.lower_expr(e)?))),
            LogicalExpr::Add(l, r) => Ok(Box::new(AddExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::Sub(l, r) => Ok(Box::new(SubExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::Mul(l, r) => Ok(Box::new(MulExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::Div(l, r) => Ok(Box::new(DivExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::Mod(l, r) => Ok(Box::new(ModExpr::new(
                self.lower_expr(l)?,
                self.lower_expr(r)?,
            ))),
            LogicalExpr::Exists(sub_op) => {
                let sub_iter = self.optimize_scoped_subplan(sub_op)?;
                Ok(Box::new(ExistsExpr::new(sub_iter)))
            }
            LogicalExpr::Aggregate { .. } => Err(crate::error::DatabaseError::QueryExecution(
                "Aggregate functions are only valid in RETURN, HAVING, or ORDER BY clauses".into(),
            )),
        }
    }

    /// Attempts to plan an `Op::Optional`, `Op::SemiJoin`, or `Op::AntiJoin` using a
    /// build-and-probe [`HashJoin`] (`LeftOuter` / `Semi` / `Anti`) when the right-hand subplan
    /// cannot be efficiently indexed per outer row:
    ///
    /// 1. **Non-indexable RHS** (`GROUP BY`, `UNION`, `ORDER BY`, `TopK`, `RETURN`, `HashJoin`,
    ///    optionally wrapped in `WHERE`/`HAVING`/`LET`) sharing join variable(s) with `left`.
    /// 2. **Disconnected equi-join RHS**: `Op::Where { op: inner, expr }` where `inner` shares no
    ///    variables with `left` and `expr` connects them only via conjunctive `L == R` equalities
    ///    (plus optional right-only filters).
    fn try_optimize_hash_outer_semi_anti(
        &mut self,
        left: &Op,
        right: &Op,
        kind: HashJoinKind,
    ) -> Result<Option<Box<dyn BindingIter>>> {
        if self.is_multi_graph() && !self.inside_graph_scope {
            return Ok(None);
        }
        let outer_bound = self.safe_assigned_vars.clone();
        let left_all = left.get_all_vars();
        let mut left_avail = outer_bound.clone();
        left_avail.extend(left_all.iter().cloned());
        let left_only: HashSet<Var> = left_all
            .iter()
            .filter(|v| !outer_bound.contains(*v))
            .cloned()
            .collect();

        // Strategy 1: Non-indexable RHS (GroupBy, Union, OrderBy, TopK, Return, HashJoin)
        if is_non_indexable_rhs(right) {
            let right_out = op_output_vars(right);
            let right_ref = right.get_referenced_vars();
            let ignores_outer = rhs_ignores_outer_scope(right);

            let (scope_vars, mut join_vars): (&HashSet<Var>, Vec<Var>) = if ignores_outer {
                let jv: Vec<Var> = left_avail
                    .iter()
                    .filter(|v| right_out.contains(*v))
                    .cloned()
                    .collect();
                (&left_avail, jv)
            } else {
                let jv: Vec<Var> = left_only
                    .iter()
                    .filter(|v| right_out.contains(*v))
                    .cloned()
                    .collect();
                (&left_only, jv)
            };
            join_vars.sort_by_key(|v| v.id);

            let join_set: HashSet<Var> = join_vars.iter().cloned().collect();
            let has_non_key_corr = right_ref
                .iter()
                .any(|v| scope_vars.contains(v) && !join_set.contains(v));

            if !join_vars.is_empty() && !has_non_key_corr {
                let left_raw = self.optimize_inner(left)?;
                let left_iter = self.apply_pending_properties(left_raw);

                let saved_safe =
                    std::mem::replace(&mut self.safe_assigned_vars, outer_bound.clone());
                let saved_pending_props = std::mem::take(&mut self.pending_properties);
                let saved_assigned_props = std::mem::take(&mut self.assigned_properties);
                let saved_pending_labels = std::mem::take(&mut self.pending_labels);
                let saved_assigned_labels = std::mem::take(&mut self.assigned_labels);
                let saved_pending_ent_props = std::mem::take(&mut self.pending_entity_properties);
                let saved_assigned_ent_props = std::mem::take(&mut self.assigned_entity_properties);

                let right_raw = self.optimize_inner(right)?;
                let right_iter = self.apply_pending_properties(right_raw);

                self.safe_assigned_vars = saved_safe;
                self.pending_properties = saved_pending_props;
                self.assigned_properties = saved_assigned_props;
                self.pending_labels = saved_pending_labels;
                self.assigned_labels = saved_assigned_labels;
                self.pending_entity_properties = saved_pending_ent_props;
                self.assigned_entity_properties = saved_assigned_ent_props;

                let mut right_out_vars: Vec<Var> = if kind == HashJoinKind::LeftOuter {
                    right_out
                        .into_iter()
                        .filter(|v| !left_avail.contains(v))
                        .collect()
                } else {
                    Vec::new()
                };
                right_out_vars.sort_by_key(|v| v.id);

                if kind == HashJoinKind::LeftOuter {
                    self.safe_assigned_vars
                        .extend(right_out_vars.iter().cloned());
                }

                return Ok(Some(
                    self.wrap_iter(Box::new(
                        HashJoin::new(
                            left_iter,
                            right_iter,
                            join_vars.clone(),
                            join_vars,
                            right_out_vars,
                            kind,
                        )
                        .with_match_nulls(false),
                    )),
                ));
            }
        }

        // Strategy 2: Disconnected RHS `Op::Where { op: inner, expr }` connected only by `L == R`
        if let Op::Where { op: inner, expr } = right {
            let inner_all = inner.get_all_vars();
            let inner_ref = inner.get_referenced_vars();
            let disconnected = !inner_all.iter().any(|v| left_only.contains(v))
                && !inner_ref.iter().any(|v| left_only.contains(v));

            if disconnected && !left_only.is_empty() && !inner_all.is_empty() {
                let mut right_avail = outer_bound.clone();
                right_avail.extend(inner_all.iter().cloned());
                let right_only: HashSet<Var> = inner_all
                    .iter()
                    .filter(|v| !outer_bound.contains(*v))
                    .cloned()
                    .collect();

                let mut conjuncts = Vec::new();
                flatten_and_ref(expr, &mut conjuncts);

                let mut left_key_exprs: Vec<LogicalExpr> = Vec::new();
                let mut right_key_exprs: Vec<LogicalExpr> = Vec::new();
                let mut right_filters: Vec<LogicalExpr> = Vec::new();
                let mut eligible = true;

                for c in conjuncts {
                    if let LogicalExpr::Eq(lhs, rhs) = c
                        && !expr_has_exists_or_agg(lhs)
                        && !expr_has_exists_or_agg(rhs)
                    {
                        let mut lvars = HashSet::new();
                        lhs.collect_vars(&mut lvars);
                        let mut rvars = HashSet::new();
                        rhs.collect_vars(&mut rvars);

                        let lhs_is_left = lvars.iter().all(|v| left_avail.contains(v))
                            && lvars.iter().any(|v| left_only.contains(v));
                        let rhs_is_right = rvars.iter().all(|v| right_avail.contains(v))
                            && rvars.iter().any(|v| right_only.contains(v));
                        let lhs_is_right = lvars.iter().all(|v| right_avail.contains(v))
                            && lvars.iter().any(|v| right_only.contains(v));
                        let rhs_is_left = rvars.iter().all(|v| left_avail.contains(v))
                            && rvars.iter().any(|v| left_only.contains(v));

                        if lhs_is_left && rhs_is_right {
                            left_key_exprs.push((**lhs).clone());
                            right_key_exprs.push((**rhs).clone());
                            continue;
                        }
                        if lhs_is_right && rhs_is_left {
                            left_key_exprs.push((**rhs).clone());
                            right_key_exprs.push((**lhs).clone());
                            continue;
                        }
                    }

                    let mut cvars = HashSet::new();
                    c.collect_vars(&mut cvars);
                    if cvars.iter().all(|v| right_avail.contains(v))
                        && !cvars.iter().any(|v| left_only.contains(v))
                    {
                        right_filters.push(c.clone());
                    } else {
                        eligible = false;
                        break;
                    }
                }

                if eligible && !left_key_exprs.is_empty() {
                    let left_raw = self.optimize_inner(left)?;
                    let (left_iter, left_key_vars) =
                        self.materialize_key_exprs(left_raw, &left_key_exprs)?;

                    let right_plan = if let Some(filter_expr) = rebuild_and_exprs(right_filters) {
                        Op::Where {
                            op: Box::new((**inner).clone()),
                            expr: filter_expr,
                        }
                    } else {
                        (**inner).clone()
                    };

                    let saved_safe =
                        std::mem::replace(&mut self.safe_assigned_vars, outer_bound.clone());
                    let saved_pending_props = std::mem::take(&mut self.pending_properties);
                    let saved_assigned_props = std::mem::take(&mut self.assigned_properties);
                    let saved_pending_labels = std::mem::take(&mut self.pending_labels);
                    let saved_assigned_labels = std::mem::take(&mut self.assigned_labels);
                    let saved_pending_ent_props =
                        std::mem::take(&mut self.pending_entity_properties);
                    let saved_assigned_ent_props =
                        std::mem::take(&mut self.assigned_entity_properties);

                    let right_raw = self.optimize_inner(&right_plan)?;
                    let (right_iter, right_key_vars) =
                        self.materialize_key_exprs(right_raw, &right_key_exprs)?;

                    self.safe_assigned_vars = saved_safe;
                    self.pending_properties = saved_pending_props;
                    self.assigned_properties = saved_assigned_props;
                    self.pending_labels = saved_pending_labels;
                    self.assigned_labels = saved_assigned_labels;
                    self.pending_entity_properties = saved_pending_ent_props;
                    self.assigned_entity_properties = saved_assigned_ent_props;

                    let mut right_out_vars: Vec<Var> = if kind == HashJoinKind::LeftOuter {
                        inner_all
                            .into_iter()
                            .filter(|v| !left_avail.contains(v))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    right_out_vars.sort_by_key(|v| v.id);

                    if kind == HashJoinKind::LeftOuter {
                        self.safe_assigned_vars
                            .extend(right_out_vars.iter().cloned());
                    }

                    return Ok(Some(self.wrap_iter(Box::new(HashJoin::new(
                        left_iter,
                        right_iter,
                        left_key_vars,
                        right_key_vars,
                        right_out_vars,
                        kind,
                    )))));
                }
            }
        }

        Ok(None)
    }

    /// Optimizes a correlated subplan (used by `OPTIONAL`, `SemiJoin`, `AntiJoin`, and `ExistsExpr`)
    /// without mutating the outer scope's `safe_assigned_vars` or pending property queues.
    fn optimize_scoped_subplan(&mut self, sub_op: &Op) -> Result<Box<dyn BindingIter>> {
        let saved_safe = self.safe_assigned_vars.clone();
        let saved_pending_props = std::mem::take(&mut self.pending_properties);
        let saved_assigned_props = self.assigned_properties.clone();
        let saved_pending_labels = std::mem::take(&mut self.pending_labels);
        let saved_assigned_labels = self.assigned_labels.clone();
        let saved_pending_ent_props = std::mem::take(&mut self.pending_entity_properties);
        let saved_assigned_ent_props = self.assigned_entity_properties.clone();

        let raw_iter = self.optimize_inner(sub_op)?;
        let iter = self.apply_pending_properties(raw_iter);

        self.safe_assigned_vars = saved_safe;
        self.pending_properties = saved_pending_props;
        self.assigned_properties = saved_assigned_props;
        self.pending_labels = saved_pending_labels;
        self.assigned_labels = saved_assigned_labels;
        self.pending_entity_properties = saved_pending_ent_props;
        self.assigned_entity_properties = saved_assigned_ent_props;

        Ok(iter)
    }

    /// Converts every pattern clause of `bgp` into its base [`Plan`] nodes.
    /// Returns `Ok(None)` if any referenced label, property key, tensor, or equality value
    /// cannot match anything in the catalog (short-circuiting the BGP to empty).
    fn build_bgp_base_plans(
        &self,
        bgp: &crate::query::logical::pattern::OpBasicGraphPattern,
    ) -> Result<Option<Vec<Box<dyn Plan>>>> {
        let mut base_plans: Vec<Box<dyn Plan>> = Vec::new();

        // 1. Node labels
        for nl in &bgp.node_labels {
            let label_target = match &nl.label {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(name) => {
                    let lid = self.catalog.get_label_id(name);
                    if !lid.is_valid() {
                        return Ok(None);
                    }
                    VarOr::Term(lid)
                }
            };
            base_plans.push(Box::new(NodeLabelPlan::new(
                self.catalog.clone(),
                nl.node.clone(),
                label_target,
            )));
        }

        // 2. Edges
        for edge in &bgp.edges {
            let label_target = match &edge.label {
                VarOr::Var(v) => VarOr::Var(v.clone()),
                VarOr::Term(name) => {
                    let lid = self.catalog.get_label_id(name);
                    if !lid.is_valid() {
                        return Ok(None);
                    }
                    VarOr::Term(lid)
                }
            };
            base_plans.push(Box::new(EdgePlan::new(
                self.catalog.clone(),
                edge.from.clone(),
                edge.to.clone(),
                label_target,
                edge.edge.clone(),
            )));
        }

        // 3. Node properties (fixed constant property values in pattern)
        for np in &bgp.node_properties {
            let kid = self.catalog.get_key_id(&np.key);
            if !kid.is_valid() {
                return Ok(None);
            }
            if let Value::Tensor(tensor) = &np.value {
                let ids = self
                    .catalog
                    .find_entities_with_tensor_property(kid, false, tensor)?;
                match &np.node {
                    VarOr::Term(nid) => {
                        if ids.binary_search(&nid.id).is_err() {
                            return Ok(None);
                        }
                    }
                    VarOr::Var(var) => {
                        if ids.is_empty() {
                            return Ok(None);
                        }
                        base_plans.push(Box::new(TensorExactPlan::new(
                            var.clone(),
                            np.key.clone(),
                            ids,
                        )));
                    }
                }
                continue;
            }
            let values = equality_value_ranges(&self.catalog, &np.value)?;
            if values.is_empty() {
                return Ok(None);
            }
            base_plans.push(Box::new(NodePropertyPlan::new(
                self.catalog.clone(),
                np.node.clone(),
                kid,
                values,
            )));
        }

        // 4. Edge properties
        for ep in &bgp.edge_properties {
            let kid = self.catalog.get_key_id(&ep.key);
            if !kid.is_valid() {
                return Ok(None);
            }
            if let Value::Tensor(tensor) = &ep.value {
                let ids = self
                    .catalog
                    .find_entities_with_tensor_property(kid, true, tensor)?;
                match &ep.edge {
                    VarOr::Term(eid) => {
                        if ids.binary_search(&eid.id).is_err() {
                            return Ok(None);
                        }
                    }
                    VarOr::Var(var) => {
                        if ids.is_empty() {
                            return Ok(None);
                        }
                        base_plans.push(Box::new(TensorExactPlan::new(
                            var.clone(),
                            ep.key.clone(),
                            ids,
                        )));
                    }
                }
                continue;
            }
            let values = equality_value_ranges(&self.catalog, &ep.value)?;
            if values.is_empty() {
                return Ok(None);
            }
            base_plans.push(Box::new(EdgePropertyPlan::new(
                self.catalog.clone(),
                ep.edge.clone(),
                kid,
                values,
            )));
        }

        // 4b. Pushed-down property range scans
        for nr in &bgp.node_property_ranges {
            let kid = self.catalog.get_key_id(&nr.key);
            if !kid.is_valid() {
                return Ok(None);
            }
            base_plans.push(Box::new(NodePropertyRangePlan::new(
                self.catalog.clone(),
                nr.node.clone(),
                kid,
                nr.min.clone(),
                nr.max.clone(),
            )));
        }
        for er in &bgp.edge_property_ranges {
            let kid = self.catalog.get_key_id(&er.key);
            if !kid.is_valid() {
                return Ok(None);
            }
            base_plans.push(Box::new(EdgePropertyRangePlan::new(
                self.catalog.clone(),
                er.edge.clone(),
                kid,
                er.min.clone(),
                er.max.clone(),
            )));
        }

        // 4c. Variable-length Regular Path Queries (RPQs)
        for path in &bgp.paths {
            let materialize_path = path
                .path_var
                .as_ref()
                .is_some_and(|pv| self.path_var_usage(pv) == PathVarUsage::Full);
            base_plans.push(Box::new(
                PathPlan::new(
                    self.catalog.clone(),
                    path.from.clone(),
                    path.to.clone(),
                    path.path_var.clone(),
                    path.mode,
                    path.expr.clone(),
                )?
                .with_materialize_path(materialize_path),
            ));
        }

        // 5. Disjoint vars
        let mut join_vars = HashSet::new();
        for plan in &base_plans {
            for v in plan.get_vars() {
                join_vars.insert(v);
            }
        }
        for dv in &bgp.disjoint_vars {
            if !join_vars.contains(dv) {
                base_plans.push(Box::new(DisjointNodePlan::new(
                    self.catalog.clone(),
                    dv.clone(),
                )));
            }
        }

        Ok(Some(base_plans))
    }

    pub fn optimize(&mut self, op: &Op) -> Result<Box<dyn BindingIter>> {
        self.optimize_with_params(op, &Params::new())
    }

    fn optimize_self_contained_scope(
        &mut self,
        slot: GraphSlot,
        graph_name: Arc<str>,
        target_catalog: Arc<GraphCatalog>,
        child: &Op,
        export_portable: bool,
    ) -> Result<Box<dyn BindingIter>> {
        let outer_bound = self.safe_assigned_vars.clone();
        let input_vars: Vec<Var> = child
            .get_referenced_vars()
            .into_iter()
            .filter(|v| outer_bound.contains(v))
            .collect();

        let prev_cat = std::mem::replace(&mut self.catalog, target_catalog);
        let prev_slot = self.active_slot.replace(slot);
        let prev_inside = std::mem::replace(&mut self.inside_graph_scope, true);
        let saved_pending_props = std::mem::take(&mut self.pending_properties);
        let saved_assigned_props = std::mem::take(&mut self.assigned_properties);
        let saved_pending_labels = std::mem::take(&mut self.pending_labels);
        let saved_assigned_labels = std::mem::take(&mut self.assigned_labels);
        let saved_pending_ent_props = std::mem::take(&mut self.pending_entity_properties);
        let saved_assigned_ent_props = std::mem::take(&mut self.assigned_entity_properties);

        let child_res = self
            .optimize_inner(child)
            .map(|it| self.apply_pending_properties(it));

        self.pending_properties = saved_pending_props;
        self.assigned_properties = saved_assigned_props;
        self.pending_labels = saved_pending_labels;
        self.assigned_labels = saved_assigned_labels;
        self.pending_entity_properties = saved_pending_ent_props;
        self.assigned_entity_properties = saved_assigned_ent_props;
        self.inside_graph_scope = prev_inside;
        self.active_slot = prev_slot;
        self.catalog = prev_cat;

        let child_iter = child_res?;
        let input_set: HashSet<&Var> = input_vars.iter().collect();
        let export_vars: Vec<Var> = child
            .get_all_vars()
            .into_iter()
            .filter(|v| !input_set.contains(v))
            .collect();

        Ok(self.wrap_iter(Box::new(GraphScopeIter::new(
            slot,
            graph_name,
            child_iter,
            input_vars,
            export_vars,
            export_portable,
        ))))
    }

    fn optimize_inner(&mut self, op: &Op) -> Result<Box<dyn BindingIter>> {
        // Projection demand applies ONLY to an immediate `OrderBy`/`TopK` child of `Op::Return`.
        if !matches!(op, Op::OrderBy { .. } | Op::TopK { .. }) {
            self.return_projection_demand = None;
        }

        // In multi-graph mode, wrap any maximal self-contained single-graph pattern subtree
        // (e.g., a bare BGP or `Where(BGP, ...)` under an ambient `USE` / `default` graph)
        // inside a `GraphScopeIter` that switches `ctx.catalog` and exports portable values.
        if self.is_multi_graph()
            && !self.inside_graph_scope
            && !matches!(
                op,
                Op::GraphScope { .. }
                    | Op::CallSubquery { .. }
                    | Op::UnitTable
                    | Op::Return { .. }
                    | Op::OrderBy { .. }
                    | Op::TopK { .. }
                    | Op::GroupBy { .. }
                    | Op::Having { .. }
                    | Op::Union { .. }
                    | Op::Explain { .. }
                    | Op::Update { .. }
                    | Op::Describe { .. }
            )
            && let Some(slot) = self.active_slot
            && op_is_self_contained_in_slot(op, slot, &self.ref_to_slot, self.default_slot)
            && let Some(graphs) = &self.graphs
            && let Some(entry) = graphs.get(slot.index()).cloned()
        {
            return self.optimize_self_contained_scope(slot, entry.name, entry.catalog, op, true);
        }

        match op {
            Op::BasicGraphPattern(bgp) => {
                let Some(mut base_plans) = self.build_bgp_base_plans(bgp)? else {
                    return Ok(self.wrap_iter(Box::new(EmptyBindingIter::new())));
                };

                if base_plans.is_empty() {
                    return Ok(self.wrap_iter(Box::new(SingleResultBindingIter::new())));
                }

                // Collect input vars from outer scope that this BGP consumes
                let mut bgp_all_vars = HashSet::new();
                for plan in &base_plans {
                    for v in plan.get_vars() {
                        bgp_all_vars.insert(v);
                    }
                }
                let input_vars: Vec<Var> = bgp_all_vars
                    .into_iter()
                    .filter(|v| self.safe_assigned_vars.contains(v))
                    .collect();

                // Prefer Leapfrog Triejoin (WCOJ) whenever a valid variable order & B+Tree
                // permutation covers all relations in the BGP.
                if let Some((mut lf_join, lf_vars)) =
                    LeapfrogOptimizer::try_build(&self.catalog, bgp, &self.safe_assigned_vars)?
                {
                    for v in &lf_vars {
                        self.assigned_properties.retain(|(pv, _)| pv != v);
                        self.assigned_labels.retain(|lv| lv != v);
                        self.assigned_entity_properties.retain(|epv| epv != v);
                        self.safe_assigned_vars.insert(v.clone());
                    }
                    let materialize_vars: Vec<Var> = match &self.referenced_anon_vars {
                        Some(ref_anon) => {
                            lf_join.prune_unreferenced_enum_targets(ref_anon);
                            lf_vars
                                .iter()
                                .filter(|v| !v.is_anonymous() || ref_anon.contains(*v))
                                .cloned()
                                .collect()
                        }
                        None => lf_vars.clone(),
                    };
                    let binding_id_iter: Box<dyn crate::query::executor::binding_id_iter::BindingIdIter> =
                        if self.profile {
                            Box::new(ProfiledBindingIdIter::new(Box::new(lf_join)))
                        } else {
                            Box::new(lf_join)
                        };
                    return Ok(self.wrap_iter(Box::new(
                        BGPIter::with_input_and_materialized_vars(
                            binding_id_iter,
                            lf_vars,
                            materialize_vars,
                            input_vars,
                        ),
                    )));
                }

                // Mixed BGP plan: run LeapfrogJoin on the eligible connected multi-way core and
                // let GreedyOptimizer attach remaining relations (ranges, RPQs, self-loops,
                // 0-free-var checks, etc.) via IndexNestedLoopJoinId / MsBfsJoinId.
                if let Some(partition) = LeapfrogOptimizer::try_partition_mixed(
                    &self.catalog,
                    bgp,
                    &self.safe_assigned_vars,
                )? && let Some(core_fallback) = self.build_bgp_base_plans(&partition.core_bgp)?
                    && let Some(rem_plans) = self.build_bgp_base_plans(&partition.remainder_bgp)?
                    && !rem_plans.is_empty()
                {
                    let keep_anon_vars = self.referenced_anon_vars.as_ref().map(|ref_anon| {
                        let mut keep = ref_anon.clone();
                        for rp in &rem_plans {
                            keep.extend(rp.get_vars());
                        }
                        keep
                    });
                    let lf_plan = LeapfrogPlan::new(
                        self.catalog.clone(),
                        partition.core_bgp,
                        core_fallback,
                        self.safe_assigned_vars.clone(),
                        keep_anon_vars,
                        partition.estimated_core_output,
                    );
                    let mut mixed_plans: Vec<Box<dyn Plan>> =
                        Vec::with_capacity(1 + rem_plans.len());
                    mixed_plans.push(Box::new(lf_plan));
                    mixed_plans.extend(rem_plans);
                    base_plans = mixed_plans;
                }

                // Fallback: GreedyOptimizer (left-deep IndexNestedLoopJoin)
                for plan in &mut base_plans {
                    plan.set_input_vars(&self.safe_assigned_vars);
                }

                // Optimize join order
                let root_plan = GreedyOptimizer::get_plan(&base_plans);

                for v in root_plan.get_vars() {
                    self.assigned_properties.retain(|(pv, _)| pv != &v);
                    self.assigned_labels.retain(|lv| lv != &v);
                    self.assigned_entity_properties.retain(|epv| epv != &v);
                    self.safe_assigned_vars.insert(v);
                }

                let binding_id_iter = if self.profile {
                    root_plan.get_profiled_iter()?
                } else {
                    root_plan.get_iter()?
                };
                let vars: Vec<Var> = root_plan.get_vars().into_iter().collect();
                let mut materialize_vars = Vec::with_capacity(vars.len());
                let mut existence_only_path_vars = Vec::new();
                for v in &vars {
                    if v.var_type == VarType::Path {
                        match self.path_var_usage(v) {
                            PathVarUsage::Full => materialize_vars.push(v.clone()),
                            PathVarUsage::ExistenceOnly => existence_only_path_vars.push(v.clone()),
                            PathVarUsage::Unused => {}
                        }
                    } else if !v.is_anonymous()
                        || self
                            .referenced_anon_vars
                            .as_ref()
                            .is_none_or(|ref_anon| ref_anon.contains(v))
                    {
                        materialize_vars.push(v.clone());
                    }
                }
                Ok(self.wrap_iter(Box::new(BGPIter::with_materialization_plan(
                    binding_id_iter,
                    vars,
                    materialize_vars,
                    existence_only_path_vars,
                    input_vars,
                ))))
            }
            Op::Where { op, expr } => {
                if let Some(fast_scan) = self.try_build_bm25_threshold_scan(op, expr)? {
                    return Ok(self.wrap_iter(fast_scan));
                }
                let child = self.optimize_inner(op)?;
                let binding_expr = self.lower_expr(expr)?;
                let child_with_props = self.apply_pending_properties(child);
                Ok(self.wrap_iter(Box::new(Filter::new(child_with_props, vec![binding_expr]))))
            }
            Op::Having { op, expr } => {
                let child = self.optimize_inner(op)?;
                let binding_expr = self.lower_expr(expr)?;
                let child_with_props = self.apply_pending_properties(child);
                Ok(self.wrap_iter(Box::new(Filter::new_having(
                    child_with_props,
                    vec![binding_expr],
                ))))
            }
            Op::Let { op, bindings } => {
                let mut current = self.optimize_inner(op)?;
                for (var, expr) in bindings {
                    let binding_expr = self.lower_expr(expr)?;
                    let derived_evals = self.take_pending_derived_evals();
                    current = self.apply_pending_properties(current);
                    let mut evals = derived_evals;
                    evals.push((var.clone(), binding_expr));
                    current = self.wrap_iter(Box::new(ExprEvaluator::new(current, evals)));
                    self.assigned_properties.retain(|(pv, _)| pv != var);
                    self.assigned_labels.retain(|lv| lv != var);
                    self.assigned_entity_properties.retain(|epv| epv != var);
                    self.safe_assigned_vars.insert(var.clone());
                }
                Ok(current)
            }
            Op::OrderBy {
                op,
                items,
                ascending,
            } => {
                let demand = self.return_projection_demand.take();
                if let Some(ordered_scan) = self.try_build_ordered_property_scan(
                    op,
                    items,
                    ascending,
                    u64::MAX,
                    0,
                    demand.as_ref(),
                )? {
                    return Ok(self.wrap_iter(ordered_scan));
                }
                let child = self.optimize_inner(op)?;
                let (child_with_props, criteria) =
                    self.prepare_order_criteria(child, items, ascending)?;
                let mut order_by = OrderBy::new(child_with_props, criteria.clone());
                if let Some(live_vars) = self.resolve_live_vars(demand.as_ref(), &criteria, &[]) {
                    order_by = order_by.with_live_vars(live_vars);
                }
                Ok(self.wrap_iter(Box::new(order_by)))
            }
            Op::GroupBy {
                op,
                group_items,
                aggregates,
            } => {
                let child = self.optimize_inner(op)?;
                let mut lowered_groups = Vec::with_capacity(group_items.len());
                for (expr, target_var) in group_items {
                    let bexpr = self.lower_expr(expr)?;
                    lowered_groups.push((bexpr, target_var.clone()));
                }
                let star_vars: Vec<Var> = if aggregates
                    .iter()
                    .any(|a| a.expr.is_none() && a.distinct)
                {
                    let mut vars: Vec<Var> = op
                        .get_all_vars()
                        .into_iter()
                        .filter(|v| !v.is_anonymous())
                        .collect();
                    vars.sort_by_key(|v| v.id);
                    vars
                } else {
                    Vec::new()
                };
                let mut lowered_aggs = Vec::with_capacity(aggregates.len());
                for agg in aggregates {
                    let bexpr = match &agg.expr {
                        Some(e) => Some(self.lower_expr(e)?),
                        None => None,
                    };
                    lowered_aggs.push(PhysicalAggregate {
                        kind: agg.kind,
                        expr: bexpr,
                        distinct: agg.distinct,
                        star_vars: if agg.expr.is_none() && agg.distinct {
                            star_vars.clone()
                        } else {
                            Vec::new()
                        },
                        target_var: agg.target_var.clone(),
                    });
                }
                let child_with_props = self.apply_pending_properties(child);
                // HashGroupBy builds fresh Bindings containing only group keys and aggregate
                // outputs, so invalidate any pre-group cached property/label assignments.
                self.assigned_properties.clear();
                self.assigned_labels.clear();
                self.assigned_entity_properties.clear();
                self.safe_assigned_vars.clear();
                for (_, target_var) in group_items {
                    self.safe_assigned_vars.insert(target_var.clone());
                }
                for agg in aggregates {
                    self.safe_assigned_vars.insert(agg.target_var.clone());
                }
                Ok(self.wrap_iter(Box::new(HashGroupBy::new(
                    child_with_props,
                    lowered_groups,
                    lowered_aggs,
                ))))
            }
            Op::TopK {
                op,
                items,
                ascending,
                limit,
                offset,
                distinct_exprs,
            } => {
                let demand = self.return_projection_demand.take();
                if distinct_exprs.is_empty() {
                    if let Some(fast_scan) =
                        self.try_build_tensor_top_k_scan(op, items, ascending, *limit, *offset)?
                    {
                        return Ok(self.wrap_iter(fast_scan));
                    }
                    if let Some(fast_scan) =
                        self.try_build_bm25_top_k_scan(op, items, ascending, *limit, *offset)?
                    {
                        return Ok(self.wrap_iter(fast_scan));
                    }
                    if let Some(ordered_scan) = self.try_build_ordered_property_scan(
                        op,
                        items,
                        ascending,
                        *limit,
                        *offset,
                        demand.as_ref(),
                    )? {
                        return Ok(self.wrap_iter(ordered_scan));
                    }
                }
                let child = self.optimize_inner(op)?;
                let (child_with_props, criteria) =
                    self.prepare_order_criteria(child, items, ascending)?;
                let off = (*offset).try_into().unwrap_or(usize::MAX);
                let lim = (*limit).try_into().unwrap_or(usize::MAX);
                if distinct_exprs.is_empty() {
                    let mut top_k = TopK::new(child_with_props, criteria.clone(), off, lim);
                    if let Some(live_vars) =
                        self.resolve_live_vars(demand.as_ref(), &criteria, &[])
                    {
                        top_k = top_k.with_live_vars(live_vars);
                    }
                    Ok(self.wrap_iter(Box::new(top_k)))
                } else {
                    let (child_with_distinct, distinct_vars) =
                        self.materialize_key_exprs(child_with_props, distinct_exprs)?;
                    let mut top_k = TopK::new(child_with_distinct, criteria.clone(), off, lim)
                        .with_distinct(distinct_vars.clone());
                    if let Some(live_vars) =
                        self.resolve_live_vars(demand.as_ref(), &criteria, &distinct_vars)
                    {
                        top_k = top_k.with_live_vars(live_vars);
                    }
                    Ok(self.wrap_iter(Box::new(top_k)))
                }
            }
            Op::Return {
                op,
                projection,
                distinct,
                limit,
                offset,
            } => {
                if matches!(op.as_ref(), Op::OrderBy { .. } | Op::TopK { .. })
                    && !projection.iter().any(|(e, _)| e.contains_exists())
                {
                    let mut vars = HashSet::new();
                    let mut derived = Vec::new();
                    for (expr, _) in projection {
                        expr.collect_vars(&mut vars);
                        expr.collect_derived_exprs(&mut derived);
                    }
                    self.return_projection_demand = Some(ProjectionDemand { vars, derived });
                }
                let child = self.optimize_inner(op)?;
                self.return_projection_demand = None;
                let mut eval_exprs = Vec::new();
                let mut proj_vars = Vec::with_capacity(projection.len());

                let use_local_cache = !(self.is_multi_graph() && !self.inside_graph_scope);
                for (expr, out_var) in projection {
                    proj_vars.push(out_var.clone());
                    let binding_expr = self.lower_expr(expr)?;
                    let is_redundant = match expr {
                        LogicalExpr::Var(v) => v == out_var,
                        LogicalExpr::Labels(inner) if use_local_cache => {
                            matches!(inner.as_ref(), LogicalExpr::Var(v) if self.get_labels_var(v) == Some(out_var))
                        }
                        LogicalExpr::Properties(inner) if use_local_cache => {
                            matches!(inner.as_ref(), LogicalExpr::Var(v) if self.get_entity_properties_var(v) == Some(out_var))
                        }
                        _ => false,
                    };
                    if !is_redundant {
                        eval_exprs.push((out_var.clone(), binding_expr));
                    }
                }

                let mut combined_evals = self.take_pending_derived_evals();
                combined_evals.extend(eval_exprs);
                let mut current = self.apply_pending_properties(child);

                if !combined_evals.is_empty() {
                    current = self.wrap_iter(Box::new(ExprEvaluator::new(current, combined_evals)));
                }

                if *distinct {
                    current = self.wrap_iter(Box::new(DistinctHash::new(current, proj_vars)));
                }

                if offset.is_some() || limit.is_some() {
                    let off = offset.unwrap_or(0).try_into().unwrap_or(usize::MAX);
                    let lim = limit.unwrap_or(u64::MAX).try_into().unwrap_or(usize::MAX);
                    current = self.wrap_iter(Box::new(Slice::new(current, off, lim)));
                }

                Ok(current)
            }
            Op::Sequence(sequence) => {
                if sequence.is_empty() {
                    return Ok(self.wrap_iter(Box::new(SingleResultBindingIter::new())));
                }
                let mut lhs_bound_vars = self.safe_assigned_vars.clone();
                lhs_bound_vars.extend(sequence[0].get_all_vars());
                let mut lhs_referenced_vars = sequence[0].get_referenced_vars();
                let mut current = self.optimize_inner(&sequence[0])?;
                for next_op in &sequence[1..] {
                    let next_iter = self.optimize_inner(next_op)?;
                    current = self.apply_pending_properties(current);
                    let rhs_bound = next_op.get_all_vars();
                    let reset_vars: Vec<Var> = rhs_bound
                        .iter()
                        .filter(|v| !lhs_bound_vars.contains(v) && lhs_referenced_vars.contains(v))
                        .cloned()
                        .collect();
                    current = self.wrap_iter(Box::new(IndexNestedLoopJoin::with_reset_vars(
                        current, next_iter, reset_vars,
                    )));
                    lhs_bound_vars.extend(rhs_bound);
                    lhs_referenced_vars.extend(next_op.get_referenced_vars());
                }
                Ok(current)
            }
            Op::Optional { left, right } => {
                if let Some(hj) =
                    self.try_optimize_hash_outer_semi_anti(left, right, HashJoinKind::LeftOuter)?
                {
                    return Ok(hj);
                }

                let mut left_vars = self.safe_assigned_vars.clone();
                let left_iter = self.optimize_inner(left)?;
                let left_iter = self.apply_pending_properties(left_iter);

                left_vars.extend(left.get_all_vars());
                let right_vars = right.get_all_vars();
                let right_only_vars: Vec<Var> = right_vars
                    .into_iter()
                    .filter(|v| !left_vars.contains(v))
                    .collect();

                let right_iter = self.optimize_scoped_subplan(right)?;
                // Variables bound by this OPTIONAL (possibly to null) are inputs for whatever
                // follows: a sibling OPTIONAL or an EXISTS must join on them, not rebind them (P5).
                // A null input makes the dependent pattern match nothing.
                self.safe_assigned_vars.extend(right_only_vars.iter().cloned());
                Ok(self.wrap_iter(Box::new(IndexLeftOuterJoin::new(
                    left_iter,
                    right_iter,
                    right_only_vars,
                ))))
            }
            Op::SemiJoin { left, right } => {
                if let Some(hj) =
                    self.try_optimize_hash_outer_semi_anti(left, right, HashJoinKind::Semi)?
                {
                    return Ok(hj);
                }
                let left_iter = self.optimize_inner(left)?;
                let left_iter = self.apply_pending_properties(left_iter);
                let right_iter = self.optimize_scoped_subplan(right)?;
                Ok(self.wrap_iter(Box::new(SemiAntiJoin::semi(left_iter, right_iter))))
            }
            Op::AntiJoin { left, right } => {
                if let Some(hj) =
                    self.try_optimize_hash_outer_semi_anti(left, right, HashJoinKind::Anti)?
                {
                    return Ok(hj);
                }
                let left_iter = self.optimize_inner(left)?;
                let left_iter = self.apply_pending_properties(left_iter);
                let right_iter = self.optimize_scoped_subplan(right)?;
                Ok(self.wrap_iter(Box::new(SemiAntiJoin::anti(left_iter, right_iter))))
            }
            Op::HashJoin {
                left,
                right,
                left_keys,
                right_keys,
            } => {
                // Variables bound before the join (by an enclosing OPTIONAL / EXISTS scope).
                let outer_bound = self.safe_assigned_vars.clone();

                let left_raw = self.optimize_inner(left)?;
                let (left_iter, left_key_vars) = self.materialize_key_exprs(left_raw, left_keys)?;

                // Optimize the right (build) branch independently of the left one, but correlated
                // with the outer scope: the build phase runs on the outer row, so outer-bound
                // variables are inputs there. Planning them as free would re-enumerate and then
                // overwrite them (Q1). At top level `outer_bound` is empty.
                let saved_safe = std::mem::replace(&mut self.safe_assigned_vars, outer_bound.clone());
                let saved_pending_props = std::mem::take(&mut self.pending_properties);
                let saved_assigned_props = std::mem::take(&mut self.assigned_properties);
                let saved_pending_labels = std::mem::take(&mut self.pending_labels);
                let saved_assigned_labels = std::mem::take(&mut self.assigned_labels);
                let saved_pending_ent_props = std::mem::take(&mut self.pending_entity_properties);
                let saved_assigned_ent_props = std::mem::take(&mut self.assigned_entity_properties);

                let right_raw = self.optimize_inner(right)?;
                let (right_iter, right_key_vars) =
                    self.materialize_key_exprs(right_raw, right_keys)?;
                let right_safe = std::mem::replace(&mut self.safe_assigned_vars, saved_safe);
                let right_assigned_props =
                    std::mem::replace(&mut self.assigned_properties, saved_assigned_props);
                let right_assigned_labels =
                    std::mem::replace(&mut self.assigned_labels, saved_assigned_labels);
                let right_assigned_ent_props = std::mem::replace(
                    &mut self.assigned_entity_properties,
                    saved_assigned_ent_props,
                );
                self.pending_properties = saved_pending_props;
                self.pending_labels = saved_pending_labels;
                self.pending_entity_properties = saved_pending_ent_props;

                // Merge right-side outputs into outer scope (outer-bound inputs are not outputs)
                let mut right_out_vars: Vec<Var> = right_safe
                    .iter()
                    .filter(|v| !outer_bound.contains(*v))
                    .cloned()
                    .collect();
                for (v, k) in &right_assigned_props {
                    if let Some(pv) = self.get_property_var(v, k)
                        && !right_out_vars.contains(pv)
                    {
                        right_out_vars.push(pv.clone());
                    }
                    self.assigned_properties.insert((v.clone(), k.clone()));
                }
                for v in &right_assigned_labels {
                    if let Some(lv) = self.get_labels_var(v)
                        && !right_out_vars.contains(lv)
                    {
                        right_out_vars.push(lv.clone());
                    }
                    self.assigned_labels.insert(v.clone());
                }
                for v in &right_assigned_ent_props {
                    if let Some(ev) = self.get_entity_properties_var(v)
                        && !right_out_vars.contains(ev)
                    {
                        right_out_vars.push(ev.clone());
                    }
                    self.assigned_entity_properties.insert(v.clone());
                }
                for kv in &right_key_vars {
                    if !right_out_vars.contains(kv) {
                        right_out_vars.push(kv.clone());
                    }
                }
                self.safe_assigned_vars.extend(right_safe);

                Ok(self.wrap_iter(Box::new(HashJoin::new(
                    left_iter,
                    right_iter,
                    left_key_vars,
                    right_key_vars,
                    right_out_vars,
                    HashJoinKind::Inner,
                ))))
            }
            Op::Union {
                branches,
                out_vars,
                all,
                limit,
                offset,
                ..
            } => {
                let mut compiled = Vec::with_capacity(branches.len());
                let outer_safe = self.safe_assigned_vars.clone();
                let saved_assigned_props = std::mem::take(&mut self.assigned_properties);
                let saved_assigned_labels = std::mem::take(&mut self.assigned_labels);
                let saved_assigned_ent_props = std::mem::take(&mut self.assigned_entity_properties);

                for (branch_op, branch_vars) in branches {
                    // Each UNION branch inherits correlated outer bindings (e.g., CALL { WITH ?p })
                    // without leaking bindings between sibling branches.
                    self.safe_assigned_vars = outer_safe.clone();
                    self.assigned_properties.clear();
                    self.assigned_labels.clear();
                    self.assigned_entity_properties.clear();

                    let b_iter = self.optimize_inner(branch_op)?;
                    let b_iter = self.apply_pending_properties(b_iter);

                    compiled.push((b_iter, branch_vars.clone()));
                }

                self.safe_assigned_vars = outer_safe;
                self.assigned_properties = saved_assigned_props;
                self.assigned_labels = saved_assigned_labels;
                self.assigned_entity_properties = saved_assigned_ent_props;

                let mut current: Box<dyn BindingIter> =
                    self.wrap_iter(Box::new(UnionIter::new(compiled, out_vars.clone())));
                if !*all {
                    current = self.wrap_iter(Box::new(DistinctHash::new(current, out_vars.clone())));
                }
                if offset.is_some() || limit.is_some() {
                    let off = offset.unwrap_or(0).try_into().unwrap_or(usize::MAX);
                    let lim = limit.unwrap_or(u64::MAX).try_into().unwrap_or(usize::MAX);
                    current = self.wrap_iter(Box::new(Slice::new(current, off, lim)));
                }
                Ok(current)
            }
            Op::UnitTable => Ok(self.wrap_iter(Box::new(SingleResultBindingIter::new()))),
            Op::Explain { op, .. } => self.optimize_inner(op),
            Op::Update { .. } => Err(crate::error::DatabaseError::QueryExecution(
                "Update queries must be executed via Database::execute() or WriteTransaction::execute()".into(),
            )),
            Op::Call { args, yield_vars } => {
                let lowered_args = args.try_map(|e| self.lower_expr(e))?;
                let iter: Box<dyn BindingIter> = match args.procedure.run {
                    Run::Rows(run) => Box::new(ProcedureRows::new(lowered_args, run, yield_vars)),
                    Run::Scan(scan) => scan(lowered_args, yield_vars.clone()),
                };
                for (_, v) in yield_vars {
                    self.assigned_properties.retain(|(pv, _)| pv != v);
                    self.assigned_labels.retain(|lv| lv != v);
                    self.assigned_entity_properties.retain(|epv| epv != v);
                    self.safe_assigned_vars.insert(v.clone());
                }
                Ok(self.wrap_iter(iter))
            }
            Op::CallSubquery {
                input,
                subquery,
                imported_vars,
                exported_vars,
                optional,
            } => {
                let outer_iter = self.optimize_inner(input)?;
                let outer_iter = self.apply_pending_properties(outer_iter);
                let outer_bound_before_call = self.safe_assigned_vars.clone();

                let saved_safe = std::mem::take(&mut self.safe_assigned_vars);
                let saved_assigned_props = std::mem::take(&mut self.assigned_properties);
                let saved_assigned_labels = std::mem::take(&mut self.assigned_labels);
                let saved_assigned_ent_props = std::mem::take(&mut self.assigned_entity_properties);
                let saved_pending_props = std::mem::take(&mut self.pending_properties);
                let saved_pending_labels = std::mem::take(&mut self.pending_labels);
                let saved_pending_ent_props = std::mem::take(&mut self.pending_entity_properties);
                let saved_inside = self.inside_graph_scope;

                for (_, inner_var) in imported_vars {
                    self.safe_assigned_vars.insert(inner_var.clone());
                }
                self.inside_graph_scope = false;

                let inner_res = self
                    .optimize_inner(subquery)
                    .map(|it| self.apply_pending_properties(it));

                self.safe_assigned_vars = saved_safe;
                self.assigned_properties = saved_assigned_props;
                self.assigned_labels = saved_assigned_labels;
                self.assigned_entity_properties = saved_assigned_ent_props;
                self.pending_properties = saved_pending_props;
                self.pending_labels = saved_pending_labels;
                self.pending_entity_properties = saved_pending_ent_props;
                self.inside_graph_scope = saved_inside;

                let inner_iter = inner_res?;
                let inner_var_count = self.var_manager.total_var_count();
                let inner_binding_id_size = self.var_manager.total_binding_id_size();

                let mut export_specs = Vec::with_capacity(exported_vars.len());
                for (inner_out, outer_out) in exported_vars {
                    let already_bound = outer_bound_before_call.contains(outer_out);
                    if !already_bound {
                        self.assigned_properties.retain(|(pv, _)| pv != outer_out);
                        self.assigned_labels.retain(|lv| lv != outer_out);
                        self.assigned_entity_properties
                            .retain(|epv| epv != outer_out);
                        // Like `Op::Optional` (rule P5), even `OPTIONAL CALL` exports must be
                        // registered in `safe_assigned_vars` so downstream patterns join on them
                        // (rejecting null) instead of rebinding them freely.
                        self.safe_assigned_vars.insert(outer_out.clone());
                    }
                    export_specs.push((inner_out.clone(), outer_out.clone(), already_bound));
                }

                Ok(self.wrap_iter(Box::new(
                    CorrelatedApplyIter::new(
                        outer_iter,
                        inner_iter,
                        imported_vars.clone(),
                        export_specs,
                        *optional,
                    )
                    .with_inner_sizes(inner_var_count, inner_binding_id_size),
                )))
            }
            Op::GraphScope {
                graph,
                alias,
                resolved_name,
                slot: explicit_slot,
                op: child,
            } => {
                let (target_slot, target_name, target_cat) = if let Some(s) = explicit_slot {
                    let graphs = self.graphs.as_ref().ok_or_else(|| {
                        DatabaseError::QueryExecution(
                            "Multi-graph execution requires a GraphWorkspace".into(),
                        )
                    })?;
                    let entry = graphs.get(s.index()).ok_or_else(|| {
                        DatabaseError::QueryExecution(format!("Invalid graph slot {}", s.0))
                    })?;
                    (*s, Arc::clone(&entry.name), Arc::clone(&entry.catalog))
                } else {
                    self.resolve_graph_slot(graph, resolved_name.as_deref())?
                };

                let prev_alias = alias
                    .as_ref()
                    .map(|a| (a.clone(), self.ref_to_slot.insert(a.clone(), target_slot)));

                let res = if !self.is_multi_graph() {
                    // Single-graph USE / GRAPH: switch catalog with zero portable-value overhead
                    // (keeps `_e0` and single-graph fast path!).
                    let prev_cat = std::mem::replace(&mut self.catalog, target_cat);
                    let prev_slot = self.active_slot.replace(target_slot);
                    let r = self.optimize_inner(child);
                    self.active_slot = prev_slot;
                    self.catalog = prev_cat;
                    r
                } else if !self.inside_graph_scope
                    && !matches!(
                        child.as_ref(),
                        Op::Return { .. }
                            | Op::GroupBy { .. }
                            | Op::Having { .. }
                            | Op::OrderBy { .. }
                            | Op::TopK { .. }
                            | Op::Union { .. }
                            | Op::CallSubquery { .. }
                            | Op::Describe { .. }
                    )
                    && op_is_self_contained_in_slot(
                        child,
                        target_slot,
                        &self.ref_to_slot,
                        self.default_slot,
                    )
                {
                    self.optimize_self_contained_scope(
                        target_slot,
                        target_name,
                        target_cat,
                        child,
                        true,
                    )
                } else {
                    // Outer `USE` or `GRAPH` containing nested other-graph references: set ambient
                    // slot/catalog and let each maximal single-graph subtree wrap itself.
                    let prev_cat = std::mem::replace(&mut self.catalog, target_cat);
                    let prev_slot = self.active_slot.replace(target_slot);
                    let r = self.optimize_inner(child);
                    self.active_slot = prev_slot;
                    self.catalog = prev_cat;
                    r
                };

                if let Some((a, old)) = prev_alias {
                    match old {
                        Some(v) => {
                            self.ref_to_slot.insert(a, v);
                        }
                        None => {
                            self.ref_to_slot.remove(&a);
                        }
                    }
                }
                res
            }
            Op::ShowIndexes { out_vars, .. } => {
                for v in out_vars {
                    self.safe_assigned_vars.insert(v.clone());
                }
                Ok(self.wrap_iter(Box::new(ShowIndexesIter::new(out_vars.clone()))))
            }
            Op::ShowTextIndexes { out_vars, .. } => {
                for v in out_vars {
                    self.safe_assigned_vars.insert(v.clone());
                }
                Ok(self.wrap_iter(Box::new(ShowTextIndexesIter::new(out_vars.clone()))))
            }
            Op::ShowBm25Indexes { out_vars, .. } => {
                for v in out_vars {
                    self.safe_assigned_vars.insert(v.clone());
                }
                Ok(self.wrap_iter(Box::new(ShowBm25IndexesIter::new(out_vars.clone()))))
            }
            Op::Describe {
                input,
                target,
                flags,
                out_vars,
                limit,
                offset,
                ..
            } => {
                let child = if let Some(child_op) = input {
                    let c = self.optimize_inner(child_op)?;
                    let c = self.apply_pending_properties(c);
                    Some(c)
                } else {
                    None
                };
                for v in out_vars {
                    self.safe_assigned_vars.insert(v.clone());
                }
                let mut iter = DescribeIter::new(
                    child,
                    target.clone(),
                    flags.clone(),
                    out_vars.clone(),
                    *limit,
                    *offset,
                );
                if let DescribeTarget::Qualified { graph, .. } = target {
                    let (slot, _, _) = self.resolve_graph_slot(graph, None)?;
                    iter = iter.with_graph_slot(slot);
                } else if let Some(slot) = self.active_slot
                    && self.is_multi_graph()
                {
                    iter = iter.with_graph_slot(slot);
                }
                Ok(self.wrap_iter(Box::new(iter)))
            }
        }
    }

    /// Attempts to lower a single-node tensor similarity `Op::TopK` query into the parallel,
    /// zero-materialization [`TensorTopKScan`] physical operator.
    fn try_build_tensor_top_k_scan(
        &mut self,
        child_op: &Op,
        items: &[LogicalExpr],
        ascending: &[bool],
        limit: u64,
        offset: u64,
    ) -> Result<Option<Box<dyn BindingIter>>> {
        if items.len() != 1 || ascending.len() != 1 {
            return Ok(None);
        }
        // Only activate when no outer correlated scope is active (top-level query)
        if !self.safe_assigned_vars.is_empty()
            || (self.is_multi_graph() && !self.inside_graph_scope)
        {
            return Ok(None);
        }

        // 1. Extract (inner_op, dist_var_opt, metric, lhs, rhs)
        let (inner_op, dist_var, metric, lhs, rhs) = match (child_op, &items[0]) {
            (
                Op::Let {
                    op: inner,
                    bindings,
                },
                LogicalExpr::Var(order_var),
            ) if bindings.len() == 1 && &bindings[0].0 == order_var => {
                if let LogicalExpr::TensorDistance { metric, lhs, rhs } = &bindings[0].1 {
                    (
                        inner.as_ref(),
                        Some(order_var.clone()),
                        *metric,
                        lhs.as_ref(),
                        rhs.as_ref(),
                    )
                } else {
                    return Ok(None);
                }
            }
            (inner, LogicalExpr::TensorDistance { metric, lhs, rhs }) => {
                (inner, None, *metric, lhs.as_ref(), rhs.as_ref())
            }
            _ => return Ok(None),
        };

        // 2. Extract optional pre-MATCH LET bindings + single-node BGP
        let (pre_let_bindings, bgp) = match inner_op {
            Op::BasicGraphPattern(bgp) => (&[][..], bgp),
            Op::Sequence(ops) if ops.len() == 2 => match (&ops[0], &ops[1]) {
                (Op::Let { op: unit, bindings }, Op::BasicGraphPattern(bgp))
                    if matches!(unit.as_ref(), Op::UnitTable) =>
                {
                    (bindings.as_slice(), bgp)
                }
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };

        // Verify BGP is a pure single-node scan with 0+ fixed labels
        if !bgp.edges.is_empty()
            || !bgp.node_properties.is_empty()
            || !bgp.edge_properties.is_empty()
            || !bgp.node_property_ranges.is_empty()
            || !bgp.edge_property_ranges.is_empty()
            || !bgp.paths.is_empty()
        {
            return Ok(None);
        }

        let mut target_var: Option<Var> = None;
        let mut required_labels: Vec<String> = Vec::new();
        for nl in &bgp.node_labels {
            let (VarOr::Var(v), VarOr::Term(label_name)) = (&nl.node, &nl.label) else {
                return Ok(None);
            };
            if let Some(ref existing) = target_var {
                if existing != v {
                    return Ok(None);
                }
            } else {
                target_var = Some(v.clone());
            }
            if !required_labels.contains(label_name) {
                required_labels.push(label_name.clone());
            }
        }
        for dv in &bgp.disjoint_vars {
            if let Some(ref existing) = target_var {
                if existing != dv {
                    return Ok(None);
                }
            } else {
                target_var = Some(dv.clone());
            }
        }
        let Some(target_var) = target_var else {
            return Ok(None);
        };

        // Ensure pre-LET bindings don't reference `target_var` or require pending properties
        let mut pre_let_vars = HashSet::new();
        for (v, expr) in pre_let_bindings {
            if v == &target_var {
                return Ok(None);
            }
            let mut props = Vec::new();
            expr.collect_properties(&mut props);
            if !props.is_empty() {
                return Ok(None);
            }
            pre_let_vars.insert(v.clone());
        }

        // 3. Identify which side of TensorDistance is `?target_var.<tensor_key>` and which is the constant query
        let is_target_tensor_prop = |e: &LogicalExpr| -> Option<String> {
            if let LogicalExpr::Property { var, key } = e
                && var == &target_var
                && self.catalog.is_tensor_key(key)
            {
                Some(key.clone())
            } else {
                None
            }
        };

        let expr_uses_target = |e: &LogicalExpr| -> bool {
            let mut props = Vec::new();
            e.collect_properties(&mut props);
            if props.iter().any(|(v, _)| v == &target_var) {
                return true;
            }
            match e {
                LogicalExpr::Var(v) => v == &target_var,
                _ => false,
            }
        };

        let (key_name, query_expr_logical) = if let Some(k) = is_target_tensor_prop(rhs)
            && !expr_uses_target(lhs)
        {
            (k, lhs)
        } else if let Some(k) = is_target_tensor_prop(lhs)
            && !expr_uses_target(rhs)
        {
            (k, rhs)
        } else {
            return Ok(None);
        };

        // Only allow query expressions that are literals, params, pre-LET vars, or properties of pre-LET vars
        let query_arg = match query_expr_logical {
            LogicalExpr::Property { var, key } if pre_let_vars.contains(var) => {
                TensorQueryArg::Property {
                    entity_var: var.clone(),
                    key_name: key.clone(),
                }
            }
            LogicalExpr::Literal(_) | LogicalExpr::Param(_) => {
                TensorQueryArg::Expr(self.lower_expr(query_expr_logical)?)
            }
            LogicalExpr::Var(v) if pre_let_vars.contains(v) => {
                TensorQueryArg::Expr(Box::new(VarExpr::new(v.clone())))
            }
            _ => return Ok(None),
        };

        // Lower pre-LET expressions
        let mut lowered_pre_lets = Vec::with_capacity(pre_let_bindings.len());
        for (v, e) in pre_let_bindings {
            lowered_pre_lets.push((v.clone(), self.lower_expr(e)?));
            self.safe_assigned_vars.insert(v.clone());
        }
        self.safe_assigned_vars.insert(target_var.clone());
        if let Some(ref dv) = dist_var {
            self.safe_assigned_vars.insert(dv.clone());
        }

        let off = offset.try_into().unwrap_or(usize::MAX);
        let lim = limit.try_into().unwrap_or(usize::MAX);

        Ok(Some(Box::new(TensorTopKScan::new(
            lowered_pre_lets,
            target_var,
            dist_var,
            key_name,
            required_labels,
            metric,
            query_arg,
            ascending[0],
            off,
            lim,
        ))))
    }

    /// Attempts to rewrite `MATCH (?x :Label) ... LET ?s = BM25_SCORE(?x, "idx", q)
    /// [WHERE ?s > t] ORDER BY ?s DESC LIMIT k [OFFSET o]` (or the same with `BM25_SCORE`
    /// directly as the sort expression) into [`Bm25SearchScan`], the exact MaxScore operator
    /// behind `CALL BM25_SEARCH`. Mirrors [`Self::try_build_tensor_top_k_scan`].
    ///
    /// Preconditions: top-level scope, no DISTINCT, single DESC sort item, a single-node BGP
    /// with 0+ fixed labels (optionally preceded by `LET` on `UnitTable`), a literal index
    /// name targeting nodes, and query/k1/b arguments that are literals, params or pre-LET
    /// variables not referencing the target. An optional `WHERE` directly below the TopK
    /// must be a single threshold comparison on the score (see [`Self::bm25_threshold`]).
    /// Anything else keeps the per-row expression path.
    ///
    /// Tie policy: the scan orders equal scores by `entity_id ASC` (like `CALL BM25_SEARCH`);
    /// the naive `TopK` may pick different entities among exact ties at the LIMIT boundary.
    /// The score prefix is identical either way.
    fn try_build_bm25_top_k_scan(
        &mut self,
        child_op: &Op,
        items: &[LogicalExpr],
        ascending: &[bool],
        limit: u64,
        offset: u64,
    ) -> Result<Option<Box<dyn BindingIter>>> {
        if items.len() != 1 || ascending.len() != 1 || ascending[0] {
            return Ok(None);
        }
        if !self.safe_assigned_vars.is_empty()
            || (self.is_multi_graph() && !self.inside_graph_scope)
        {
            return Ok(None);
        }

        // Optional WHERE layer between TopK and the pattern: a single threshold comparison
        // on the score becomes the scan's fixed floor.
        let (child_op, pred) = match child_op {
            Op::Where { op, expr } => (op.as_ref(), Some(expr)),
            _ => (child_op, None),
        };

        // 1. Extract the score operands (via a single-binding LET or the sort expression).
        let (parts, score_expr) = match (child_op, &items[0]) {
            (
                Op::Let {
                    op: inner,
                    bindings,
                },
                LogicalExpr::Var(order_var),
            ) if bindings.len() == 1 && &bindings[0].0 == order_var => {
                if let LogicalExpr::Bm25Score {
                    object,
                    index_name,
                    query,
                    k1,
                    b,
                } = &bindings[0].1
                {
                    (
                        Bm25ScoreParts {
                            inner_op: inner.as_ref(),
                            score_var: Some(order_var.clone()),
                            object: object.as_ref(),
                            index_name: index_name.as_ref(),
                            query: query.as_ref(),
                            k1: k1.as_deref(),
                            b: b.as_deref(),
                        },
                        &bindings[0].1,
                    )
                } else {
                    return Ok(None);
                }
            }
            (
                inner,
                score_expr @ LogicalExpr::Bm25Score {
                    object,
                    index_name,
                    query,
                    k1,
                    b,
                },
            ) => (
                Bm25ScoreParts {
                    inner_op: inner,
                    score_var: None,
                    object: object.as_ref(),
                    index_name: index_name.as_ref(),
                    query: query.as_ref(),
                    k1: k1.as_deref(),
                    b: b.as_deref(),
                },
                score_expr,
            ),
            _ => return Ok(None),
        };

        let threshold = match pred {
            Some(p) => match Self::bm25_threshold(p, score_expr, parts.score_var.as_ref()) {
                Some(t) => Some(t),
                None => return Ok(None),
            },
            None => None,
        };
        self.bm25_scan_from_parts(parts, threshold, Some(limit), offset)
    }

    /// Attempts to rewrite `MATCH (?x :Label) ... WHERE BM25_SCORE(?x, "idx", q) > t`
    /// (with or without a score `LET`) into a fixed-floor [`Bm25SearchScan`]. Hooked into
    /// `Op::Where`; when `ORDER BY ... LIMIT` sits above, the TopK path peels the same
    /// WHERE itself and combines the floor with top-k retrieval.
    fn try_build_bm25_threshold_scan(
        &mut self,
        child_op: &Op,
        expr: &LogicalExpr,
    ) -> Result<Option<Box<dyn BindingIter>>> {
        if !self.safe_assigned_vars.is_empty()
            || (self.is_multi_graph() && !self.inside_graph_scope)
        {
            return Ok(None);
        }
        // LET ?s = BM25_SCORE(...) below the WHERE, predicate on ?s or on the expression.
        if let Op::Let {
            op: inner,
            bindings,
        } = child_op
            && bindings.len() == 1
            && let LogicalExpr::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } = &bindings[0].1
            && let Some((t, inclusive)) =
                Self::bm25_threshold(expr, &bindings[0].1, Some(&bindings[0].0))
        {
            return self.bm25_scan_from_parts(
                Bm25ScoreParts {
                    inner_op: inner.as_ref(),
                    score_var: Some(bindings[0].0.clone()),
                    object: object.as_ref(),
                    index_name: index_name.as_ref(),
                    query: query.as_ref(),
                    k1: k1.as_deref(),
                    b: b.as_deref(),
                },
                Some((t, inclusive)),
                None,
                0,
            );
        }
        // BM25_SCORE directly in the predicate, over the bare pattern.
        let Some(score_expr) = Self::bm25_comparison_score(expr) else {
            return Ok(None);
        };
        let LogicalExpr::Bm25Score {
            object,
            index_name,
            query,
            k1,
            b,
        } = score_expr
        else {
            return Ok(None);
        };
        let Some((t, inclusive)) = Self::bm25_threshold(expr, score_expr, None) else {
            return Ok(None);
        };
        self.bm25_scan_from_parts(
            Bm25ScoreParts {
                inner_op: child_op,
                score_var: None,
                object: object.as_ref(),
                index_name: index_name.as_ref(),
                query: query.as_ref(),
                k1: k1.as_deref(),
                b: b.as_deref(),
            },
            Some((t, inclusive)),
            None,
            0,
        )
    }

    /// The `BM25_SCORE` operand of a comparison expression, if any.
    fn bm25_comparison_score(expr: &LogicalExpr) -> Option<&LogicalExpr> {
        let (l, r) = match expr {
            LogicalExpr::Gt(l, r)
            | LogicalExpr::Gte(l, r)
            | LogicalExpr::Lt(l, r)
            | LogicalExpr::Lte(l, r) => (l.as_ref(), r.as_ref()),
            _ => return None,
        };
        match (l, r) {
            (s @ LogicalExpr::Bm25Score { .. }, _) => Some(s),
            (_, s @ LogicalExpr::Bm25Score { .. }) => Some(s),
            _ => None,
        }
    }

    /// Recognizes a single threshold comparison against the score (the `BM25_SCORE`
    /// expression or its `LET` variable): `score > t`, `score >= t`, `t < score`,
    /// `t <= score` with a finite numeric literal `t`. Returns `(t, inclusive)`.
    ///
    /// Fire rule: strict comparisons need `t >= 0`, inclusive ones `t > 0` — at or below
    /// zero the naive filter also admits indexed entities scoring exactly 0.0, which the
    /// retrieval scan never emits, so those shapes keep the per-row path.
    fn bm25_threshold(
        expr: &LogicalExpr,
        score: &LogicalExpr,
        score_var: Option<&Var>,
    ) -> Option<(f64, bool)> {
        let (lhs, rhs, inclusive, flipped) = match expr {
            LogicalExpr::Gt(l, r) => (l.as_ref(), r.as_ref(), false, false),
            LogicalExpr::Gte(l, r) => (l.as_ref(), r.as_ref(), true, false),
            LogicalExpr::Lt(l, r) => (l.as_ref(), r.as_ref(), false, true),
            LogicalExpr::Lte(l, r) => (l.as_ref(), r.as_ref(), true, true),
            _ => return None,
        };
        let (score_side, lit_side) = if flipped { (rhs, lhs) } else { (lhs, rhs) };
        let matches_score = match score_side {
            LogicalExpr::Var(v) => score_var == Some(v),
            other => other == score,
        };
        if !matches_score {
            return None;
        }
        let t = match lit_side {
            LogicalExpr::Literal(Value::Int(n)) => *n as f64,
            LogicalExpr::Literal(Value::Double(d)) => *d,
            _ => return None,
        };
        if !t.is_finite() {
            return None;
        }
        if inclusive {
            if t <= 0.0 {
                return None;
            }
        } else if t < 0.0 {
            return None;
        }
        Some((t, inclusive))
    }

    /// Shared bottom half of the BM25_SCORE rewrites: validates the pattern and arguments,
    /// builds `BM25_SEARCH` call args and the scan. The limit arg holds `offset + limit`;
    /// the scan skips `offset` rows. `threshold` switches the scan to fixed-floor mode.
    fn bm25_scan_from_parts(
        &mut self,
        parts: Bm25ScoreParts<'_>,
        threshold: Option<(f64, bool)>,
        limit: Option<u64>,
        offset: u64,
    ) -> Result<Option<Box<dyn BindingIter>>> {
        let Bm25ScoreParts {
            inner_op,
            score_var,
            object,
            index_name,
            query,
            k1,
            b,
        } = parts;

        // 2. Literal index name targeting nodes; unknown names fall through to the per-row
        // path, which errors at plan time with the CALL BM25_SEARCH message.
        let LogicalExpr::Literal(Value::String(index_name_str)) = index_name else {
            return Ok(None);
        };
        let Some((meta, _idx)) = self.catalog.get_bm25_index(index_name_str) else {
            return Ok(None);
        };
        if meta.target != IndexTarget::NodeProperty {
            return Ok(None);
        }

        // 3. The object must be the bare target variable of a single-node BGP.
        let LogicalExpr::Var(target_var) = object else {
            return Ok(None);
        };
        if target_var.var_type != VarType::Node {
            return Ok(None);
        }
        let (pre_let_bindings, bgp) = match inner_op {
            Op::BasicGraphPattern(bgp) => (&[][..], bgp),
            Op::Sequence(ops) if ops.len() == 2 => match (&ops[0], &ops[1]) {
                (Op::Let { op: unit, bindings }, Op::BasicGraphPattern(bgp))
                    if matches!(unit.as_ref(), Op::UnitTable) =>
                {
                    (bindings.as_slice(), bgp)
                }
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        if !bgp.edges.is_empty()
            || !bgp.node_properties.is_empty()
            || !bgp.edge_properties.is_empty()
            || !bgp.node_property_ranges.is_empty()
            || !bgp.edge_property_ranges.is_empty()
            || !bgp.paths.is_empty()
        {
            return Ok(None);
        }
        let mut target_in_bgp = false;
        let mut required_labels: Vec<String> = Vec::new();
        for nl in &bgp.node_labels {
            let (VarOr::Var(v), VarOr::Term(label_name)) = (&nl.node, &nl.label) else {
                return Ok(None);
            };
            if v != target_var {
                return Ok(None);
            }
            target_in_bgp = true;
            if !required_labels.contains(label_name) {
                required_labels.push(label_name.clone());
            }
        }
        for dv in &bgp.disjoint_vars {
            if dv != target_var {
                return Ok(None);
            }
            target_in_bgp = true;
        }
        if !target_in_bgp {
            return Ok(None);
        }

        // 4. Pre-LET bindings must not reference the target or need pending properties.
        let mut pre_let_vars = HashSet::new();
        for (v, expr) in pre_let_bindings {
            if v == target_var {
                return Ok(None);
            }
            let mut props = Vec::new();
            expr.collect_properties(&mut props);
            if !props.is_empty() {
                return Ok(None);
            }
            pre_let_vars.insert(v.clone());
        }

        // 5. Query/k1/b: literals, params or pre-LET variables only (no target references,
        // no property reads — those keep the per-row path).
        let allowed_arg = |e: &LogicalExpr| -> bool {
            match e {
                LogicalExpr::Literal(_) | LogicalExpr::Param(_) => true,
                LogicalExpr::Var(v) => pre_let_vars.contains(v),
                _ => false,
            }
        };
        if !allowed_arg(query)
            || k1.is_some_and(|e| !allowed_arg(e))
            || b.is_some_and(|e| !allowed_arg(e))
        {
            return Ok(None);
        }

        // 6. Build the scan: omit `limit` for unbounded threshold scans (`limit.is_none()`),
        // short-circuit `LIMIT 0 OFFSET N` to `limit = 0, offset = 0`, otherwise pass `offset + limit`.
        let procedure = crate::query::procedures::find("BM25_SEARCH")
            .map_err(crate::error::DatabaseError::QueryExecution)?;
        let mut positional: Vec<ArgExpr<Box<dyn BindingExpr>>> = vec![
            ArgExpr::One(Box::new(ConstantExpr::new(Value::string(
                index_name_str.as_ref(),
            )))),
            ArgExpr::One(self.lower_expr(query)?),
        ];
        let off = match limit {
            None => 0,
            Some(0) => {
                positional.push(ArgExpr::One(Box::new(ConstantExpr::new(Value::Int(0)))));
                0
            }
            Some(lim) => {
                let total = i64::try_from(lim.saturating_add(offset)).unwrap_or(i64::MAX);
                positional.push(ArgExpr::One(Box::new(ConstantExpr::new(Value::Int(total)))));
                offset.try_into().unwrap_or(usize::MAX)
            }
        };
        let mut named: Vec<(String, ArgExpr<Box<dyn BindingExpr>>)> = Vec::new();
        if !required_labels.is_empty() {
            named.push((
                "labels".to_string(),
                ArgExpr::List(
                    required_labels
                        .iter()
                        .map(|l| {
                            Box::new(ConstantExpr::new(Value::string(l.as_str())))
                                as Box<dyn BindingExpr>
                        })
                        .collect(),
                ),
            ));
        }
        if let Some(k) = k1 {
            named.push(("k1".to_string(), ArgExpr::One(self.lower_expr(k)?)));
        }
        if let Some(b) = b {
            named.push(("b".to_string(), ArgExpr::One(self.lower_expr(b)?)));
        }
        let args = CallArgs::bind(procedure, positional, named)
            .map_err(crate::error::DatabaseError::QueryExecution)?;

        let mut yield_vars = vec![("object".to_string(), target_var.clone())];
        if let Some(sv) = &score_var {
            yield_vars.push(("score".to_string(), sv.clone()));
        }

        let mut lowered_pre_lets = Vec::with_capacity(pre_let_bindings.len());
        for (v, e) in pre_let_bindings {
            lowered_pre_lets.push((v.clone(), self.lower_expr(e)?));
            self.safe_assigned_vars.insert(v.clone());
        }
        self.safe_assigned_vars.insert(target_var.clone());
        if let Some(sv) = &score_var {
            self.safe_assigned_vars.insert(sv.clone());
        }

        let mut scan =
            Bm25SearchScan::new(args, yield_vars).with_order_by_rewrite(lowered_pre_lets, off);
        if let Some((t, inclusive)) = threshold {
            scan = scan.with_threshold(t, inclusive);
        }
        Ok(Some(Box::new(scan)))
    }

    fn resolve_live_vars(
        &self,
        demand: Option<&ProjectionDemand>,
        criteria: &[(Var, bool)],
        distinct_vars: &[Var],
    ) -> Option<Vec<usize>> {
        let demand = demand?;
        let mut ids = Vec::with_capacity(
            criteria.len() + distinct_vars.len() + demand.vars.len() + demand.derived.len(),
        );
        for (v, _) in criteria {
            ids.push(v.id);
        }
        for v in distinct_vars {
            ids.push(v.id);
        }
        for v in &demand.vars {
            ids.push(v.id);
        }
        for de in &demand.derived {
            match de {
                DerivedExpr::Property { var, key } => {
                    if let Some(pv) = self.get_property_var(var, key) {
                        ids.push(pv.id);
                    }
                }
                DerivedExpr::Labels(var) => {
                    if let Some(lv) = self.get_labels_var(var) {
                        ids.push(lv.id);
                    }
                }
                DerivedExpr::Properties(var) => {
                    if let Some(ev) = self.get_entity_properties_var(var) {
                        ids.push(ev.id);
                    }
                }
                DerivedExpr::QualifiedProperty { .. }
                | DerivedExpr::QualifiedLabels { .. }
                | DerivedExpr::QualifiedProperties { .. } => {}
            }
        }
        ids.sort_unstable();
        ids.dedup();
        Some(ids)
    }

    /// Attempts to lower a single-node `ORDER BY ?n.prop [ASC|DESC] [LIMIT K [OFFSET O]]` query
    /// into [`OrderedPropertyScan`] over `key_value_node` (`ASC` via `BptIter`, `DESC` via
    /// `BptRevIter`), falling back transparently to `TopK`/`OrderBy` if runtime type probing
    /// encounters `StrExt`, mixed types, or `NaN`.
    fn try_build_ordered_property_scan(
        &mut self,
        child_op: &Op,
        items: &[LogicalExpr],
        ascending: &[bool],
        limit: u64,
        offset: u64,
        demand: Option<&ProjectionDemand>,
    ) -> Result<Option<Box<dyn BindingIter>>> {
        if items.len() != 1
            || ascending.len() != 1
            || !self.safe_assigned_vars.is_empty()
            || (self.is_multi_graph() && !self.inside_graph_scope)
        {
            return Ok(None);
        }

        let LogicalExpr::Property { var, key } = &items[0] else {
            return Ok(None);
        };
        if var.var_type != VarType::Node {
            return Ok(None);
        }

        let Op::BasicGraphPattern(bgp) = child_op else {
            return Ok(None);
        };
        if !bgp.edges.is_empty()
            || !bgp.node_properties.is_empty()
            || !bgp.edge_properties.is_empty()
            || !bgp.node_property_ranges.is_empty()
            || !bgp.edge_property_ranges.is_empty()
            || !bgp.paths.is_empty()
        {
            return Ok(None);
        }

        let mut required_labels = Vec::new();
        for nl in &bgp.node_labels {
            match (&nl.node, &nl.label) {
                (VarOr::Var(v), VarOr::Term(label_str)) if v == var => {
                    let lid = self.catalog.get_label_id(label_str);
                    if !lid.is_valid() {
                        return Ok(None);
                    }
                    required_labels.push(lid);
                }
                _ => return Ok(None),
            }
        }
        for dv in &bgp.disjoint_vars {
            if dv != var {
                return Ok(None);
            }
        }
        if required_labels.is_empty() && bgp.disjoint_vars.is_empty() {
            return Ok(None);
        }

        let key_id = self.catalog.get_key_id(key);
        if !key_id.is_valid() {
            return Ok(None);
        }

        let asc = ascending[0];
        let total_nodes = self.catalog.node_count_estimation();
        let nodes_with_key = self.catalog.nodes_with_key_count(key_id);
        if total_nodes == 0 || nodes_with_key == 0 {
            return Ok(None);
        }
        // For unbounded ORDER BY, avoid N random node_label point probes when labels are selective.
        if limit == u64::MAX
            && required_labels
                .iter()
                .any(|&lid| self.catalog.nodes_with_label_count(lid) < total_nodes)
        {
            return Ok(None);
        }

        // Build fallback first so `prop_var` and `assigned_properties` are registered consistently
        // for downstream `Op::Return` (eliminating any redundant `AssignProperties` lookup).
        let child = self.optimize_inner(child_op)?;
        let (child_with_props, criteria) = self.prepare_order_criteria(child, items, ascending)?;
        let prop_var = criteria[0].0.clone();
        let off: usize = offset.try_into().unwrap_or(usize::MAX);
        let lim: usize = if limit == u64::MAX {
            usize::MAX
        } else {
            limit.try_into().unwrap_or(usize::MAX)
        };
        let fallback: Box<dyn BindingIter> = if limit == u64::MAX {
            let mut order_by = OrderBy::new(child_with_props, criteria.clone());
            if let Some(live_vars) = self.resolve_live_vars(demand, &criteria, &[]) {
                order_by = order_by.with_live_vars(live_vars);
            }
            Box::new(order_by)
        } else {
            let mut top_k = TopK::new(child_with_props, criteria.clone(), off, lim);
            if let Some(live_vars) = self.resolve_live_vars(demand, &criteria, &[]) {
                top_k = top_k.with_live_vars(live_vars);
            }
            Box::new(top_k)
        };
        // Profiled on its own so EXPLAIN ANALYZE shows the fallback's work as its own (E4).
        let fallback = self.wrap_iter(fallback);

        Ok(Some(Box::new(OrderedPropertyScan::new(
            self.catalog.clone(),
            var.clone(),
            prop_var,
            key_id,
            key.clone(),
            required_labels,
            asc,
            off,
            lim,
            fallback,
        ))))
    }

    fn materialize_key_exprs(
        &mut self,
        child: Box<dyn BindingIter>,
        exprs: &[LogicalExpr],
    ) -> Result<(Box<dyn BindingIter>, Vec<Var>)> {
        let mut eval_exprs = Vec::new();
        let mut key_vars = Vec::with_capacity(exprs.len());

        let use_local_assign = !(self.is_multi_graph() && !self.inside_graph_scope);
        for expr in exprs {
            match expr {
                LogicalExpr::Var(v) => key_vars.push(v.clone()),
                LogicalExpr::Property { var, key } if use_local_assign => {
                    let pv = self.request_property(var.clone(), key);
                    key_vars.push(pv);
                }
                other => {
                    let anon = self.var_manager.create_anonymous_var(VarType::Variant);
                    let lowered = self.lower_expr(other)?;
                    eval_exprs.push((anon.clone(), lowered));
                    key_vars.push(anon);
                }
            }
        }

        let mut combined_evals = self.take_pending_derived_evals();
        combined_evals.extend(eval_exprs);
        let mut iter = self.apply_pending_properties(child);
        if !combined_evals.is_empty() {
            iter = self.wrap_iter(Box::new(ExprEvaluator::new(iter, combined_evals)));
        }
        Ok((iter, key_vars))
    }

    fn prepare_order_criteria(
        &mut self,
        child: Box<dyn BindingIter>,
        items: &[LogicalExpr],
        ascending: &[bool],
    ) -> Result<PreparedOrderCriteria> {
        let mut eval_exprs = Vec::new();
        let mut criteria = Vec::with_capacity(items.len());

        let use_local_assign = !(self.is_multi_graph() && !self.inside_graph_scope);
        for (item, asc) in items.iter().zip(ascending) {
            match item {
                LogicalExpr::Var(v) => {
                    criteria.push((v.clone(), *asc));
                }
                LogicalExpr::Property { var, key } if use_local_assign => {
                    let prop_var = self.request_property(var.clone(), key);
                    criteria.push((prop_var, *asc));
                }
                LogicalExpr::Labels(inner)
                    if use_local_assign && matches!(inner.as_ref(), LogicalExpr::Var(_)) =>
                {
                    if let LogicalExpr::Var(v) = inner.as_ref() {
                        let labels_var = self.request_labels(v.clone());
                        criteria.push((labels_var, *asc));
                    }
                }
                LogicalExpr::Properties(inner)
                    if use_local_assign && matches!(inner.as_ref(), LogicalExpr::Var(_)) =>
                {
                    if let LogicalExpr::Var(v) = inner.as_ref() {
                        let props_var = self.request_entity_properties(v.clone());
                        criteria.push((props_var, *asc));
                    }
                }
                other => {
                    let anon_var = self.var_manager.create_anonymous_var(VarType::Variant);
                    let binding_expr = self.lower_expr(other)?;
                    eval_exprs.push((anon_var.clone(), binding_expr));
                    criteria.push((anon_var, *asc));
                }
            }
        }

        let mut combined_evals = self.take_pending_derived_evals();
        combined_evals.extend(eval_exprs);
        let mut child_with_props = self.apply_pending_properties(child);
        if !combined_evals.is_empty() {
            child_with_props = self.wrap_iter(Box::new(ExprEvaluator::new(
                child_with_props,
                combined_evals,
            )));
        }
        Ok((child_with_props, criteria))
    }
}

/// Collects all anonymous variables referenced outside a single `Op::BasicGraphPattern`
/// (e.g. in expressions, multi-BGP joins/optionals, or procedures). Returns `None` if an
/// `Op::Update` is present (conservatively keeping all variables materialized).
fn collect_referenced_anon_vars(op: &Op) -> Option<HashSet<Var>> {
    fn walk_expr(
        expr: &LogicalExpr,
        referenced: &mut HashSet<Var>,
        bgp_seen: &mut HashSet<Var>,
        has_update: &mut bool,
    ) {
        match expr {
            LogicalExpr::Var(v) | LogicalExpr::Property { var: v, .. } => {
                if v.is_anonymous() {
                    referenced.insert(v.clone());
                }
            }
            LogicalExpr::Param(_) | LogicalExpr::Literal(_) => {}
            LogicalExpr::Exists(sub_op) => walk_op(sub_op, referenced, bgp_seen, has_update),
            LogicalExpr::Qualified { target, .. }
            | LogicalExpr::QualifiedProperty { target, .. } => {
                walk_expr(target, referenced, bgp_seen, has_update);
            }
            LogicalExpr::Labels(e)
            | LogicalExpr::Properties(e)
            | LogicalExpr::Len(e)
            | LogicalExpr::Not(e) => {
                walk_expr(e, referenced, bgp_seen, has_update);
            }
            LogicalExpr::Str {
                expr,
                include_edges,
            } => {
                walk_expr(expr, referenced, bgp_seen, has_update);
                if let Some(inc) = include_edges {
                    walk_expr(inc, referenced, bgp_seen, has_update);
                }
            }
            LogicalExpr::Aggregate { expr, .. } => {
                if let Some(e) = expr {
                    walk_expr(e, referenced, bgp_seen, has_update);
                }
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
                walk_expr(l, referenced, bgp_seen, has_update);
                walk_expr(r, referenced, bgp_seen, has_update);
            }
            LogicalExpr::EditDistance { lhs, rhs, metric } => {
                walk_expr(lhs, referenced, bgp_seen, has_update);
                walk_expr(rhs, referenced, bgp_seen, has_update);
                if let Some(m) = metric {
                    walk_expr(m, referenced, bgp_seen, has_update);
                }
            }
            LogicalExpr::Normalize { expr, form } => {
                walk_expr(expr, referenced, bgp_seen, has_update);
                if let Some(f) = form {
                    walk_expr(f, referenced, bgp_seen, has_update);
                }
            }
            LogicalExpr::Regex {
                text,
                pattern,
                flags,
            } => {
                walk_expr(text, referenced, bgp_seen, has_update);
                walk_expr(pattern, referenced, bgp_seen, has_update);
                if let Some(fl) = flags {
                    walk_expr(fl, referenced, bgp_seen, has_update);
                }
            }
            LogicalExpr::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } => {
                walk_expr(object, referenced, bgp_seen, has_update);
                walk_expr(index_name, referenced, bgp_seen, has_update);
                walk_expr(query, referenced, bgp_seen, has_update);
                if let Some(k) = k1 {
                    walk_expr(k, referenced, bgp_seen, has_update);
                }
                if let Some(b) = b {
                    walk_expr(b, referenced, bgp_seen, has_update);
                }
            }
            LogicalExpr::List(items) | LogicalExpr::Coalesce(items) => {
                for item in items {
                    walk_expr(item, referenced, bgp_seen, has_update);
                }
            }
            LogicalExpr::Dict(entries) => {
                for (_, v) in entries {
                    walk_expr(v, referenced, bgp_seen, has_update);
                }
            }
        }
    }

    fn walk_op(
        op: &Op,
        referenced: &mut HashSet<Var>,
        bgp_seen: &mut HashSet<Var>,
        has_update: &mut bool,
    ) {
        match op {
            Op::BasicGraphPattern(_) => {
                for v in op.get_all_vars() {
                    if v.is_anonymous() && !bgp_seen.insert(v.clone()) {
                        // Shared across two distinct BGPs (e.g. OPTIONAL / HashJoin / EXISTS)
                        referenced.insert(v);
                    }
                }
            }
            Op::Where { op, expr } | Op::Having { op, expr } => {
                walk_op(op, referenced, bgp_seen, has_update);
                walk_expr(expr, referenced, bgp_seen, has_update);
            }
            Op::Let { op, bindings } => {
                walk_op(op, referenced, bgp_seen, has_update);
                for (v, e) in bindings {
                    if v.is_anonymous() {
                        referenced.insert(v.clone());
                    }
                    walk_expr(e, referenced, bgp_seen, has_update);
                }
            }
            Op::OrderBy { op, items, .. } | Op::TopK { op, items, .. } => {
                walk_op(op, referenced, bgp_seen, has_update);
                for e in items {
                    walk_expr(e, referenced, bgp_seen, has_update);
                }
            }
            Op::GroupBy {
                op,
                group_items,
                aggregates,
            } => {
                walk_op(op, referenced, bgp_seen, has_update);
                for (e, v) in group_items {
                    walk_expr(e, referenced, bgp_seen, has_update);
                    if v.is_anonymous() {
                        referenced.insert(v.clone());
                    }
                }
                for agg in aggregates {
                    if let Some(e) = &agg.expr {
                        walk_expr(e, referenced, bgp_seen, has_update);
                    }
                    if agg.target_var.is_anonymous() {
                        referenced.insert(agg.target_var.clone());
                    }
                }
            }
            Op::Return { op, projection, .. } => {
                walk_op(op, referenced, bgp_seen, has_update);
                for (e, v) in projection {
                    walk_expr(e, referenced, bgp_seen, has_update);
                    if v.is_anonymous() {
                        referenced.insert(v.clone());
                    }
                }
            }
            Op::Sequence(ops) => {
                for sub in ops {
                    walk_op(sub, referenced, bgp_seen, has_update);
                }
            }
            Op::Optional { left, right }
            | Op::SemiJoin { left, right }
            | Op::AntiJoin { left, right } => {
                walk_op(left, referenced, bgp_seen, has_update);
                walk_op(right, referenced, bgp_seen, has_update);
            }
            Op::HashJoin {
                left,
                right,
                left_keys,
                right_keys,
            } => {
                walk_op(left, referenced, bgp_seen, has_update);
                walk_op(right, referenced, bgp_seen, has_update);
                for e in left_keys.iter().chain(right_keys.iter()) {
                    walk_expr(e, referenced, bgp_seen, has_update);
                }
            }
            Op::Union {
                branches, out_vars, ..
            } => {
                for (bop, bvars) in branches {
                    walk_op(bop, referenced, bgp_seen, has_update);
                    for v in bvars {
                        if v.is_anonymous() {
                            referenced.insert(v.clone());
                        }
                    }
                }
                for v in out_vars {
                    if v.is_anonymous() {
                        referenced.insert(v.clone());
                    }
                }
            }
            Op::Explain { op, .. } | Op::GraphScope { op, .. } => {
                walk_op(op, referenced, bgp_seen, has_update)
            }
            Op::Update { .. } => {
                *has_update = true;
            }
            Op::Call { args, yield_vars } => {
                for arg in args.exprs() {
                    walk_expr(arg, referenced, bgp_seen, has_update);
                }
                for (_, v) in yield_vars {
                    if v.is_anonymous() {
                        referenced.insert(v.clone());
                    }
                }
            }
            Op::CallSubquery {
                input,
                subquery,
                imported_vars,
                exported_vars,
                ..
            } => {
                walk_op(input, referenced, bgp_seen, has_update);
                walk_op(subquery, referenced, bgp_seen, has_update);
                for (outer, inner) in imported_vars {
                    if outer.is_anonymous() {
                        referenced.insert(outer.clone());
                    }
                    if inner.is_anonymous() {
                        referenced.insert(inner.clone());
                    }
                }
                for (inner, outer) in exported_vars {
                    if inner.is_anonymous() {
                        referenced.insert(inner.clone());
                    }
                    if outer.is_anonymous() {
                        referenced.insert(outer.clone());
                    }
                }
            }
            Op::Describe { input, target, .. } => {
                if let Some(child) = input {
                    walk_op(child, referenced, bgp_seen, has_update);
                }
                if let crate::query::logical::op::DescribeTarget::Var(v) = target
                    && v.is_anonymous()
                {
                    referenced.insert(v.clone());
                }
            }
            Op::UnitTable
            | Op::ShowIndexes { .. }
            | Op::ShowTextIndexes { .. }
            | Op::ShowBm25Indexes { .. } => {}
        }
    }

    let mut referenced = HashSet::new();
    let mut bgp_seen = HashSet::new();
    let mut has_update = false;
    walk_op(op, &mut referenced, &mut bgp_seen, &mut has_update);
    if has_update { None } else { Some(referenced) }
}

/// Classifies every `VarType::Path` variable in `op` as `Unused`, `ExistenceOnly` (only checked
/// for nullness via non-distinct `COUNT(?p)`, `?p IS NULL`, or `?p IS NOT NULL`), or `Full`.
///
/// Returns `None` (conservative `Full` for all path variables) when the root operator has no
/// explicit output projection (`Op::Return` / `Op::Union`) or when an `Op::Update` is present.
fn collect_path_var_usage(op: &Op) -> Option<HashMap<Var, PathVarUsage>> {
    let mut root = op;
    while let Op::Explain { op: inner, .. } = root {
        root = inner;
    }
    if !matches!(root, Op::Return { .. } | Op::Union { .. }) {
        return None;
    }

    fn mark(map: &mut HashMap<Var, PathVarUsage>, v: &Var, usage: PathVarUsage) {
        if v.var_type == VarType::Path {
            map.entry(v.clone())
                .and_modify(|cur| {
                    if usage > *cur {
                        *cur = usage;
                    }
                })
                .or_insert(usage);
        }
    }

    fn walk_expr(
        expr: &LogicalExpr,
        map: &mut HashMap<Var, PathVarUsage>,
        defined_paths: &mut HashSet<Var>,
        has_update: &mut bool,
    ) {
        match expr {
            LogicalExpr::Var(v) | LogicalExpr::Property { var: v, .. } => {
                mark(map, v, PathVarUsage::Full);
            }
            LogicalExpr::Param(_) | LogicalExpr::Literal(_) => {}
            LogicalExpr::Exists(sub_op) => walk_op(sub_op, map, defined_paths, has_update),
            LogicalExpr::Eq(l, r) | LogicalExpr::Neq(l, r) => match (l.as_ref(), r.as_ref()) {
                (LogicalExpr::Var(v), LogicalExpr::Literal(Value::Null))
                | (LogicalExpr::Literal(Value::Null), LogicalExpr::Var(v)) => {
                    mark(map, v, PathVarUsage::ExistenceOnly);
                }
                _ => {
                    walk_expr(l, map, defined_paths, has_update);
                    walk_expr(r, map, defined_paths, has_update);
                }
            },
            LogicalExpr::Aggregate {
                kind,
                expr,
                distinct,
            } => {
                if *kind == AggregateKind::Count && !*distinct {
                    match expr.as_deref() {
                        Some(LogicalExpr::Var(v)) => mark(map, v, PathVarUsage::ExistenceOnly),
                        Some(e) => walk_expr(e, map, defined_paths, has_update),
                        None => {}
                    }
                } else if let Some(e) = expr {
                    walk_expr(e, map, defined_paths, has_update);
                }
            }
            LogicalExpr::Qualified { target, .. }
            | LogicalExpr::QualifiedProperty { target, .. } => {
                walk_expr(target, map, defined_paths, has_update);
            }
            LogicalExpr::Labels(e)
            | LogicalExpr::Properties(e)
            | LogicalExpr::Len(e)
            | LogicalExpr::Not(e) => {
                walk_expr(e, map, defined_paths, has_update);
            }
            LogicalExpr::Str {
                expr,
                include_edges,
            } => {
                walk_expr(expr, map, defined_paths, has_update);
                if let Some(inc) = include_edges {
                    walk_expr(inc, map, defined_paths, has_update);
                }
            }
            LogicalExpr::Add(l, r)
            | LogicalExpr::Sub(l, r)
            | LogicalExpr::Mul(l, r)
            | LogicalExpr::Div(l, r)
            | LogicalExpr::Mod(l, r)
            | LogicalExpr::Lt(l, r)
            | LogicalExpr::Lte(l, r)
            | LogicalExpr::Gt(l, r)
            | LogicalExpr::Gte(l, r)
            | LogicalExpr::And(l, r)
            | LogicalExpr::Or(l, r)
            | LogicalExpr::TensorDistance { lhs: l, rhs: r, .. } => {
                walk_expr(l, map, defined_paths, has_update);
                walk_expr(r, map, defined_paths, has_update);
            }
            LogicalExpr::EditDistance { lhs, rhs, metric } => {
                walk_expr(lhs, map, defined_paths, has_update);
                walk_expr(rhs, map, defined_paths, has_update);
                if let Some(m) = metric {
                    walk_expr(m, map, defined_paths, has_update);
                }
            }
            LogicalExpr::Normalize { expr, form } => {
                walk_expr(expr, map, defined_paths, has_update);
                if let Some(f) = form {
                    walk_expr(f, map, defined_paths, has_update);
                }
            }
            LogicalExpr::Regex {
                text,
                pattern,
                flags,
            } => {
                walk_expr(text, map, defined_paths, has_update);
                walk_expr(pattern, map, defined_paths, has_update);
                if let Some(fl) = flags {
                    walk_expr(fl, map, defined_paths, has_update);
                }
            }
            LogicalExpr::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } => {
                walk_expr(object, map, defined_paths, has_update);
                walk_expr(index_name, map, defined_paths, has_update);
                walk_expr(query, map, defined_paths, has_update);
                if let Some(k) = k1 {
                    walk_expr(k, map, defined_paths, has_update);
                }
                if let Some(b) = b {
                    walk_expr(b, map, defined_paths, has_update);
                }
            }
            LogicalExpr::List(items) | LogicalExpr::Coalesce(items) => {
                for item in items {
                    walk_expr(item, map, defined_paths, has_update);
                }
            }
            LogicalExpr::Dict(entries) => {
                for (_, v) in entries {
                    walk_expr(v, map, defined_paths, has_update);
                }
            }
        }
    }

    fn walk_op(
        op: &Op,
        map: &mut HashMap<Var, PathVarUsage>,
        defined_paths: &mut HashSet<Var>,
        has_update: &mut bool,
    ) {
        match op {
            Op::BasicGraphPattern(bgp) => {
                // Defensive check: if a VarType::Path ever appears in two PathPatterns, keep Full.
                for p in &bgp.paths {
                    if let Some(pv) = &p.path_var
                        && !defined_paths.insert(pv.clone())
                    {
                        mark(map, pv, PathVarUsage::Full);
                    }
                }
            }
            Op::Where { op, expr } | Op::Having { op, expr } => {
                walk_op(op, map, defined_paths, has_update);
                walk_expr(expr, map, defined_paths, has_update);
            }
            Op::Let { op, bindings } => {
                walk_op(op, map, defined_paths, has_update);
                for (v, e) in bindings {
                    mark(map, v, PathVarUsage::Full);
                    walk_expr(e, map, defined_paths, has_update);
                }
            }
            Op::OrderBy { op, items, .. } => {
                walk_op(op, map, defined_paths, has_update);
                for e in items {
                    walk_expr(e, map, defined_paths, has_update);
                }
            }
            Op::TopK {
                op,
                items,
                distinct_exprs,
                ..
            } => {
                walk_op(op, map, defined_paths, has_update);
                for e in items.iter().chain(distinct_exprs.iter()) {
                    walk_expr(e, map, defined_paths, has_update);
                }
            }
            Op::GroupBy {
                op,
                group_items,
                aggregates,
            } => {
                walk_op(op, map, defined_paths, has_update);
                for (e, _) in group_items {
                    walk_expr(e, map, defined_paths, has_update);
                }
                for agg in aggregates {
                    if agg.kind == AggregateKind::Count && !agg.distinct {
                        match &agg.expr {
                            Some(LogicalExpr::Var(v)) => {
                                mark(map, v, PathVarUsage::ExistenceOnly);
                            }
                            Some(e) => walk_expr(e, map, defined_paths, has_update),
                            None => {}
                        }
                    } else if agg.expr.is_none() && agg.distinct {
                        // COUNT(DISTINCT *) hashes every non-anonymous variable in child `op`.
                        for v in op.get_all_vars() {
                            mark(map, &v, PathVarUsage::Full);
                        }
                    } else if let Some(e) = &agg.expr {
                        walk_expr(e, map, defined_paths, has_update);
                    }
                }
            }
            Op::Return { op, projection, .. } => {
                walk_op(op, map, defined_paths, has_update);
                for (e, _) in projection {
                    walk_expr(e, map, defined_paths, has_update);
                }
            }
            Op::Sequence(ops) => {
                for sub in ops {
                    walk_op(sub, map, defined_paths, has_update);
                }
            }
            Op::Optional { left, right }
            | Op::SemiJoin { left, right }
            | Op::AntiJoin { left, right } => {
                walk_op(left, map, defined_paths, has_update);
                walk_op(right, map, defined_paths, has_update);
            }
            Op::HashJoin {
                left,
                right,
                left_keys,
                right_keys,
            } => {
                walk_op(left, map, defined_paths, has_update);
                walk_op(right, map, defined_paths, has_update);
                for e in left_keys.iter().chain(right_keys.iter()) {
                    walk_expr(e, map, defined_paths, has_update);
                }
            }
            Op::Union {
                branches, out_vars, ..
            } => {
                for (bop, bvars) in branches {
                    walk_op(bop, map, defined_paths, has_update);
                    for v in bvars {
                        mark(map, v, PathVarUsage::Full);
                    }
                }
                for v in out_vars {
                    mark(map, v, PathVarUsage::Full);
                }
            }
            Op::Explain { op, .. } | Op::GraphScope { op, .. } => {
                walk_op(op, map, defined_paths, has_update)
            }
            Op::Update { .. } => {
                *has_update = true;
            }
            Op::Call { args, .. } => {
                for e in args.exprs() {
                    walk_expr(e, map, defined_paths, has_update);
                }
            }
            Op::CallSubquery {
                input,
                subquery,
                imported_vars,
                exported_vars,
                ..
            } => {
                walk_op(input, map, defined_paths, has_update);
                walk_op(subquery, map, defined_paths, has_update);
                for (outer, inner) in imported_vars {
                    mark(map, outer, PathVarUsage::Full);
                    mark(map, inner, PathVarUsage::Full);
                }
                for (inner, outer) in exported_vars {
                    mark(map, inner, PathVarUsage::Full);
                    mark(map, outer, PathVarUsage::Full);
                }
            }
            Op::Describe { input, target, .. } => {
                if let Some(child) = input {
                    walk_op(child, map, defined_paths, has_update);
                }
                if let crate::query::logical::op::DescribeTarget::Var(v) = target {
                    mark(map, v, PathVarUsage::Full);
                }
            }
            Op::UnitTable
            | Op::ShowIndexes { .. }
            | Op::ShowTextIndexes { .. }
            | Op::ShowBm25Indexes { .. } => {}
        }
    }

    let mut map = HashMap::new();
    let mut defined_paths = HashSet::new();
    let mut has_update = false;
    walk_op(op, &mut map, &mut defined_paths, &mut has_update);
    if has_update { None } else { Some(map) }
}

fn is_non_indexable_rhs(op: &Op) -> bool {
    match op {
        Op::GroupBy { .. }
        | Op::Union { .. }
        | Op::OrderBy { .. }
        | Op::TopK { .. }
        | Op::Return { .. }
        | Op::HashJoin { .. } => true,
        Op::Where { op, .. } | Op::Having { op, .. } | Op::Let { op, .. } => {
            is_non_indexable_rhs(op)
        }
        _ => false,
    }
}

fn rhs_ignores_outer_scope(op: &Op) -> bool {
    match op {
        Op::Union { .. } => true,
        Op::Where { op, .. }
        | Op::Having { op, .. }
        | Op::Let { op, .. }
        | Op::OrderBy { op, .. }
        | Op::TopK { op, .. }
        | Op::Return { op, .. } => rhs_ignores_outer_scope(op),
        _ => false,
    }
}

fn op_output_vars(op: &Op) -> HashSet<Var> {
    match op {
        Op::GroupBy {
            group_items,
            aggregates,
            ..
        } => {
            let mut out = HashSet::new();
            for (_, v) in group_items {
                out.insert(v.clone());
            }
            for agg in aggregates {
                out.insert(agg.target_var.clone());
            }
            out
        }
        Op::Union { out_vars, .. } => out_vars.iter().cloned().collect(),
        Op::Return { projection, .. } => projection.iter().map(|(_, v)| v.clone()).collect(),
        Op::Where { op, .. }
        | Op::Having { op, .. }
        | Op::OrderBy { op, .. }
        | Op::TopK { op, .. } => op_output_vars(op),
        Op::Let { op, bindings } => {
            let mut out = op_output_vars(op);
            for (v, _) in bindings {
                out.insert(v.clone());
            }
            out
        }
        other => other.get_all_vars(),
    }
}

fn flatten_and_ref<'a>(expr: &'a LogicalExpr, out: &mut Vec<&'a LogicalExpr>) {
    match expr {
        LogicalExpr::And(l, r) => {
            flatten_and_ref(l, out);
            flatten_and_ref(r, out);
        }
        other => out.push(other),
    }
}

fn rebuild_and_exprs(mut exprs: Vec<LogicalExpr>) -> Option<LogicalExpr> {
    if exprs.is_empty() {
        return None;
    }
    let mut it = exprs.drain(..);
    let mut acc = it.next().unwrap();
    for e in it {
        acc = LogicalExpr::And(Box::new(acc), Box::new(e));
    }
    Some(acc)
}

fn expr_has_exists_or_agg(expr: &LogicalExpr) -> bool {
    match expr {
        LogicalExpr::Exists(_) | LogicalExpr::Aggregate { .. } => true,
        LogicalExpr::Var(_)
        | LogicalExpr::Param(_)
        | LogicalExpr::Property { .. }
        | LogicalExpr::Literal(_) => false,
        LogicalExpr::Qualified { target, .. } | LogicalExpr::QualifiedProperty { target, .. } => {
            expr_has_exists_or_agg(target)
        }
        LogicalExpr::Labels(e)
        | LogicalExpr::Properties(e)
        | LogicalExpr::Len(e)
        | LogicalExpr::Not(e) => expr_has_exists_or_agg(e),
        LogicalExpr::Str {
            expr,
            include_edges,
        } => {
            expr_has_exists_or_agg(expr)
                || include_edges.as_deref().is_some_and(expr_has_exists_or_agg)
        }
        LogicalExpr::Normalize { expr, form } => {
            expr_has_exists_or_agg(expr) || form.as_deref().is_some_and(expr_has_exists_or_agg)
        }
        LogicalExpr::Regex {
            text,
            pattern,
            flags,
        } => {
            expr_has_exists_or_agg(text)
                || expr_has_exists_or_agg(pattern)
                || flags.as_deref().is_some_and(expr_has_exists_or_agg)
        }
        LogicalExpr::EditDistance { lhs, rhs, metric } => {
            expr_has_exists_or_agg(lhs)
                || expr_has_exists_or_agg(rhs)
                || metric.as_deref().is_some_and(expr_has_exists_or_agg)
        }
        LogicalExpr::Bm25Score {
            object,
            index_name,
            query,
            k1,
            b,
        } => {
            expr_has_exists_or_agg(object)
                || expr_has_exists_or_agg(index_name)
                || expr_has_exists_or_agg(query)
                || k1.as_deref().is_some_and(expr_has_exists_or_agg)
                || b.as_deref().is_some_and(expr_has_exists_or_agg)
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
            expr_has_exists_or_agg(l) || expr_has_exists_or_agg(r)
        }
        LogicalExpr::List(items) | LogicalExpr::Coalesce(items) => {
            items.iter().any(expr_has_exists_or_agg)
        }
        LogicalExpr::Dict(entries) => entries.iter().any(|(_, v)| expr_has_exists_or_agg(v)),
    }
}
