use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::catalog::ids::{EdgeId, KeyId};
use crate::error::Result;
use crate::query::executor::binding_id_iter::assign_range::{AssignRange, Term};
use crate::query::executor::binding_id_iter::{BindingIdIter, IndexScan};
use crate::query::logical::pattern::VarOr;
use crate::query::optimizer::plan::{Plan, check_set_input_var, get_assign_range_var_or};
use crate::query::var::Var;
use crate::storage::bplus_tree::Record;

#[derive(Debug, Clone)]
pub struct EdgePropertyPlan {
    catalog: Arc<GraphCatalog>,
    edge: VarOr<EdgeId>,
    key: KeyId,
    value: Record<9>,
    edge_assigned: bool,
}

impl EdgePropertyPlan {
    pub fn new(
        catalog: Arc<GraphCatalog>,
        edge: VarOr<EdgeId>,
        key: KeyId,
        value: Record<9>,
    ) -> Self {
        let edge_assigned = !edge.is_var();
        Self {
            catalog,
            edge,
            key,
            value,
            edge_assigned,
        }
    }
}

impl Plan for EdgePropertyPlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        let total_edges = self.catalog.edge_count_estimation() as f64;
        let count = self.catalog.edges_with_key_count(self.key) as f64;

        if self.edge_assigned {
            if total_edges == 0.0 {
                0.0
            } else {
                count / total_edges
            }
        } else {
            count / 3.0
        }
    }

    fn get_vars(&self) -> HashSet<Var> {
        let mut vars = HashSet::new();
        if let VarOr::Var(v) = &self.edge
            && !self.edge_assigned
        {
            vars.insert(v.clone());
        }
        vars
    }

    fn set_input_vars(&mut self, input_vars: &HashSet<Var>) {
        check_set_input_var(input_vars, &self.edge, &mut self.edge_assigned);
    }

    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        let edge_target = match &self.edge {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(eid) => VarOr::Term(eid.to_6_bytes()),
        };

        if self.edge_assigned {
            // edge_key_value (19B): Edge (6) + Key (4) + Value (9)
            let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                get_assign_range_var_or::<19, 6>(&edge_target, self.edge_assigned, 0),
                Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 6)),
                Box::new(Term::<19, 9>::new(*self.value.as_bytes(), 10)),
            ];
            Ok(Box::new(IndexScan::new(
                self.catalog.edge_key_value.clone(),
                ranges,
            )))
        } else {
            // key_value_edge (19B): Key (4) + Value (9) + Edge (6)
            let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 0)),
                Box::new(Term::<19, 9>::new(*self.value.as_bytes(), 4)),
                get_assign_range_var_or::<19, 6>(&edge_target, self.edge_assigned, 13),
            ];
            Ok(Box::new(IndexScan::new(
                self.catalog.key_value_edge.clone(),
                ranges,
            )))
        }
    }
}
