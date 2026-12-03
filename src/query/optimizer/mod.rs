pub mod join_order;
pub mod plan;
pub mod plans;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::assign_properties::PropertyRequest;
use crate::query::executor::binding_iter::{
    AssignProperties, BGPIter, BindingIter, DistinctHash, EmptyBindingIter, ExprEvaluator, Filter,
    IndexNestedLoopJoin, OrderBy, ProfiledBindingIter, SingleResultBindingIter, Slice,
};
use crate::query::expr::{
    AddExpr, AndExpr, BindingExpr, ConstantExpr, EqExpr, GtExpr, GteExpr, LtExpr, LteExpr,
    NotEqExpr, NotExpr, OrExpr, SubExpr, VarExpr,
};
use crate::query::logical::expr::LogicalExpr;
use crate::query::logical::op::Op;
use crate::query::logical::pattern::VarOr;
pub use crate::query::optimizer::join_order::GreedyOptimizer;
pub use crate::query::optimizer::plan::Plan;
use crate::query::optimizer::plans::{
    DisjointNodePlan, EdgePlan, EdgePropertyPlan, NodeLabelPlan, NodePropertyPlan,
};
use crate::query::var::{Var, VarManager, VarType};

/// Translates a logical query operator `Op` into a physical Volcano iterator pipeline `BindingIter`.
pub struct Optimizer {
    catalog: Arc<GraphCatalog>,
    var_manager: VarManager,
    safe_assigned_vars: HashSet<Var>,
    pending_properties: Vec<PropertyRequest>,
    assigned_properties: HashSet<(Var, String)>,
    property_var_cache: HashMap<(Var, String), Var>,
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
            profile: false,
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
        let prev = self.profile;
        self.profile = true;
        let res = self.optimize(op);
        self.profile = prev;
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
        self.var_manager.create_context(self.catalog.clone())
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
        if self.assigned_properties.insert((var.clone(), key.to_string())) {
            self.pending_properties.push(PropertyRequest::new(
                var,
                key.to_string(),
                prop_var.clone(),
            ));
        }
        prop_var
    }

    pub fn apply_pending_properties(
        &mut self,
        child: Box<dyn BindingIter>,
    ) -> Box<dyn BindingIter> {
        if self.pending_properties.is_empty() {
            child
        } else {
            let reqs = std::mem::take(&mut self.pending_properties);
            self.wrap_iter(Box::new(AssignProperties::new(child, reqs)))
        }
    }

    pub fn lower_expr(&mut self, expr: &LogicalExpr) -> Result<Box<dyn BindingExpr>> {
        match expr {
            LogicalExpr::Var(v) => Ok(Box::new(VarExpr::new(v.clone()))),
            LogicalExpr::Property { var, key } => {
                let prop_var = self.request_property(var.clone(), key);
                Ok(Box::new(VarExpr::new(prop_var)))
            }
            LogicalExpr::Literal(val) => Ok(Box::new(ConstantExpr::new(val.clone()))),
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
        }
    }

    pub fn optimize(&mut self, op: &Op) -> Result<Box<dyn BindingIter>> {
        match op {
            Op::BasicGraphPattern(bgp) => {
                let mut base_plans: Vec<Box<dyn Plan>> = Vec::new();

                // 1. Node labels
                for nl in &bgp.node_labels {
                    let label_target = match &nl.label {
                        VarOr::Var(v) => VarOr::Var(v.clone()),
                        VarOr::Term(name) => {
                            let lid = self.catalog.get_label_id(name);
                            if !lid.is_valid() {
                                return Ok(self.wrap_iter(Box::new(EmptyBindingIter::new())));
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
                                return Ok(self.wrap_iter(Box::new(EmptyBindingIter::new())));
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
                        return Ok(self.wrap_iter(Box::new(EmptyBindingIter::new())));
                    }
                    let val_rec = np.value.to_record(|s| self.catalog.put_ext_str(s))?;
                    base_plans.push(Box::new(NodePropertyPlan::new(
                        self.catalog.clone(),
                        np.node.clone(),
                        kid,
                        val_rec,
                    )));
                }

                // 4. Edge properties
                for ep in &bgp.edge_properties {
                    let kid = self.catalog.get_key_id(&ep.key);
                    if !kid.is_valid() {
                        return Ok(self.wrap_iter(Box::new(EmptyBindingIter::new())));
                    }
                    let val_rec = ep.value.to_record(|s| self.catalog.put_ext_str(s))?;
                    base_plans.push(Box::new(EdgePropertyPlan::new(
                        self.catalog.clone(),
                        ep.edge.clone(),
                        kid,
                        val_rec,
                    )));
                }

                // 5. Disjoint vars
                let mut join_vars = HashSet::new();
                for plan in &base_plans {
                    for v in plan.get_vars() {
                        join_vars.insert(v);
                    }
                }
                for dv in &bgp.disjoint_vars {
                    if !join_vars.contains(dv) && !self.safe_assigned_vars.contains(dv) {
                        base_plans.push(Box::new(DisjointNodePlan::new(
                            self.catalog.clone(),
                            dv.clone(),
                        )));
                    }
                }

                if base_plans.is_empty() {
                    return Ok(self.wrap_iter(Box::new(SingleResultBindingIter::new())));
                }

                // Set input vars
                for plan in &mut base_plans {
                    plan.set_input_vars(&self.safe_assigned_vars);
                }

                // Optimize join order
                let root_plan = GreedyOptimizer::get_plan(&base_plans);

                for v in root_plan.get_vars() {
                    self.assigned_properties.retain(|(pv, _)| pv != &v);
                    self.safe_assigned_vars.insert(v);
                }

                let binding_id_iter = if self.profile {
                    root_plan.get_profiled_iter()?
                } else {
                    root_plan.get_iter()?
                };
                let vars: Vec<Var> = root_plan.get_vars().into_iter().collect();
                Ok(self.wrap_iter(Box::new(BGPIter::new(binding_id_iter, vars))))
            }
            Op::Where { op, expr } => {
                let child = self.optimize(op)?;
                let binding_expr = self.lower_expr(expr)?;
                let child_with_props = self.apply_pending_properties(child);
                Ok(self.wrap_iter(Box::new(Filter::new(child_with_props, vec![binding_expr]))))
            }
            Op::OrderBy {
                op,
                items,
                ascending,
            } => {
                let child = self.optimize(op)?;
                let mut eval_exprs = Vec::new();
                let mut criteria = Vec::with_capacity(items.len());

                for (item, asc) in items.iter().zip(ascending) {
                    match item {
                        LogicalExpr::Var(v) => {
                            criteria.push((v.clone(), *asc));
                        }
                        LogicalExpr::Property { var, key } => {
                            let prop_var = self.request_property(var.clone(), key);
                            criteria.push((prop_var, *asc));
                        }
                        other => {
                            let anon_var = self.var_manager.create_anonymous_var(VarType::Variant);
                            let binding_expr = self.lower_expr(other)?;
                            eval_exprs.push((anon_var.clone(), binding_expr));
                            criteria.push((anon_var, *asc));
                        }
                    }
                }

                let mut child_with_props = self.apply_pending_properties(child);
                if !eval_exprs.is_empty() {
                    child_with_props =
                        self.wrap_iter(Box::new(ExprEvaluator::new(child_with_props, eval_exprs)));
                }
                Ok(self.wrap_iter(Box::new(OrderBy::new(child_with_props, criteria))))
            }
            Op::Return {
                op,
                projection,
                distinct,
                limit,
                offset,
            } => {
                let child = self.optimize(op)?;
                let mut eval_exprs = Vec::new();
                let mut proj_vars = Vec::with_capacity(projection.len());

                for (expr, out_var) in projection {
                    proj_vars.push(out_var.clone());
                    let binding_expr = self.lower_expr(expr)?;
                    let is_redundant = match expr {
                        LogicalExpr::Var(v) => v == out_var,
                        _ => false,
                    };
                    if !is_redundant {
                        eval_exprs.push((out_var.clone(), binding_expr));
                    }
                }

                let mut current = self.apply_pending_properties(child);

                if !eval_exprs.is_empty() {
                    current = self.wrap_iter(Box::new(ExprEvaluator::new(current, eval_exprs)));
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
                let mut current = self.optimize(&sequence[0])?;
                for next_op in &sequence[1..] {
                    let next_iter = self.optimize(next_op)?;
                    current = self.apply_pending_properties(current);
                    current = self.wrap_iter(Box::new(IndexNestedLoopJoin::new(current, next_iter)));
                }
                Ok(current)
            }
            Op::UnitTable => Ok(self.wrap_iter(Box::new(SingleResultBindingIter::new()))),
            Op::Explain { op, .. } => self.optimize(op),
        }
    }
}
