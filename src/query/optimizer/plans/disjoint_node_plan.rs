use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::error::Result;
use crate::query::executor::binding_id_iter::{BindingIdIter, NodeScan};
use crate::query::explain::PlanEstimate;
use crate::query::optimizer::plan::Plan;
use crate::query::var::Var;

#[derive(Debug, Clone)]
pub struct DisjointNodePlan {
    catalog: Arc<GraphCatalog>,
    node: Var,
    node_assigned: bool,
}

impl DisjointNodePlan {
    pub fn new(catalog: Arc<GraphCatalog>, node: Var) -> Self {
        Self {
            catalog,
            node,
            node_assigned: false,
        }
    }
}

impl Plan for DisjointNodePlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        if self.node_assigned {
            1.0
        } else {
            self.catalog.node_count_estimation() as f64
        }
    }

    fn get_vars(&self) -> HashSet<Var> {
        let mut vars = HashSet::new();
        if !self.node_assigned {
            vars.insert(self.node.clone());
        }
        vars
    }

    fn set_input_vars(&mut self, input_vars: &HashSet<Var>) {
        if input_vars.contains(&self.node) {
            self.node_assigned = true;
        }
    }

    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        let estimate = PlanEstimate::new(self.estimate_output_size(), self.estimate_cost());
        Ok(Box::new(NodeScan::with_estimate(
            self.catalog.node_name.clone(),
            self.node.clone(),
            self.node_assigned,
            estimate,
        )))
    }
}
