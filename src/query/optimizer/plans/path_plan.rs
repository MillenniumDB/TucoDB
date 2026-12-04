use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::catalog::ids::NodeId;
use crate::error::Result;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::path_iter::{BfsPathIter, RpqNfa};
use crate::query::explain::PlanEstimate;
use crate::query::logical::path::{PathExpr, PathMode};
use crate::query::logical::pattern::VarOr;
use crate::query::optimizer::plan::{Plan, check_set_input_var};
use crate::query::var::Var;

/// Cost-based plan node for a variable-length Regular Path Query (`(?a)=[RPQ]=>(?b)`).
#[derive(Debug, Clone)]
pub struct PathPlan {
    catalog: Arc<GraphCatalog>,
    from: VarOr<NodeId>,
    to: VarOr<NodeId>,
    path_var: Option<Var>,
    mode: PathMode,
    expr: PathExpr,
    from_assigned: bool,
    to_assigned: bool,
}

impl PathPlan {
    pub fn new(
        catalog: Arc<GraphCatalog>,
        from: VarOr<NodeId>,
        to: VarOr<NodeId>,
        path_var: Option<Var>,
        mode: PathMode,
        expr: PathExpr,
    ) -> Self {
        let from_assigned = !from.is_var();
        let to_assigned = !to.is_var();
        Self {
            catalog,
            from,
            to,
            path_var,
            mode,
            expr,
            from_assigned,
            to_assigned,
        }
    }
}

impl Plan for PathPlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        let n = (self.catalog.node_count_estimation() as f64).max(1.0);
        match (self.from_assigned, self.to_assigned) {
            (true, true) => 1.0,
            (true, false) | (false, true) => n.sqrt().max(5.0),
            (false, false) => n * n.sqrt(),
        }
    }

    fn estimate_cost(&self) -> f64 {
        // Penalize unbound path scans so GreedyOptimizer always binds at least one endpoint first
        let base = self.estimate_output_size();
        match (self.from_assigned, self.to_assigned) {
            (true, true) => base * 5.0,
            (true, false) | (false, true) => base * 10.0,
            (false, false) => base * 100.0,
        }
    }

    fn get_vars(&self) -> HashSet<Var> {
        let mut vars = HashSet::new();
        if let VarOr::Var(v) = &self.from
            && !self.from_assigned
        {
            vars.insert(v.clone());
        }
        if let VarOr::Var(v) = &self.to
            && !self.to_assigned
        {
            vars.insert(v.clone());
        }
        if let Some(pv) = &self.path_var {
            vars.insert(pv.clone());
        }
        vars
    }

    fn set_input_vars(&mut self, input_vars: &HashSet<Var>) {
        check_set_input_var(input_vars, &self.from, &mut self.from_assigned);
        check_set_input_var(input_vars, &self.to, &mut self.to_assigned);
    }

    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        let nfa = RpqNfa::compile(&self.expr, &self.catalog);
        let desc = format!("({})=[{} {}]=>({})", self.from, self.mode, self.expr, self.to);
        let estimate = Some(PlanEstimate::new(
            self.estimate_output_size(),
            self.estimate_cost(),
        ));
        Ok(Box::new(BfsPathIter::new(
            self.catalog.clone(),
            self.from.clone(),
            self.to.clone(),
            self.from_assigned,
            self.to_assigned,
            self.path_var.clone(),
            self.mode,
            nfa,
            desc,
            estimate,
        )))
    }
}
