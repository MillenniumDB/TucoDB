use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::catalog::ids::{KeyId, NodeId};
use crate::error::Result;
use crate::query::executor::binding_id_iter::assign_range::{AssignRange, Term};
use crate::query::executor::binding_id_iter::{BindingIdIter, IndexScan};
use crate::query::logical::pattern::VarOr;
use crate::query::optimizer::plan::{Plan, check_set_input_var, get_assign_range_var_or};
use crate::query::var::Var;
use crate::storage::bplus_tree::Record;

#[derive(Debug, Clone)]
pub struct NodePropertyPlan {
    catalog: Arc<GraphCatalog>,
    node: VarOr<NodeId>,
    key: KeyId,
    value: Record<9>,
    node_assigned: bool,
}

impl NodePropertyPlan {
    pub fn new(
        catalog: Arc<GraphCatalog>,
        node: VarOr<NodeId>,
        key: KeyId,
        value: Record<9>,
    ) -> Self {
        let node_assigned = !node.is_var();
        Self {
            catalog,
            node,
            key,
            value,
            node_assigned,
        }
    }
}

impl Plan for NodePropertyPlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        let total_nodes = self.catalog.node_count_estimation() as f64;
        let count = self.catalog.nodes_with_key_count(self.key) as f64;

        if self.node_assigned {
            if total_nodes == 0.0 {
                0.0
            } else {
                count / total_nodes
            }
        } else {
            count / 3.0
        }
    }

    fn get_vars(&self) -> HashSet<Var> {
        let mut vars = HashSet::new();
        if let VarOr::Var(v) = &self.node
            && !self.node_assigned
        {
            vars.insert(v.clone());
        }
        vars
    }

    fn set_input_vars(&mut self, input_vars: &HashSet<Var>) {
        check_set_input_var(input_vars, &self.node, &mut self.node_assigned);
    }

    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        let node_target = match &self.node {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
        };

        if self.node_assigned {
            // node_key_value (19B): Node (6) + Key (4) + Value (9)
            let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                get_assign_range_var_or::<19, 6>(&node_target, self.node_assigned, 0),
                Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 6)),
                Box::new(Term::<19, 9>::new(*self.value.as_bytes(), 10)),
            ];
            Ok(Box::new(IndexScan::new(
                self.catalog.node_key_value.clone(),
                ranges,
            )))
        } else {
            // key_value_node (19B): Key (4) + Value (9) + Node (6)
            let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 0)),
                Box::new(Term::<19, 9>::new(*self.value.as_bytes(), 4)),
                get_assign_range_var_or::<19, 6>(&node_target, self.node_assigned, 13),
            ];
            Ok(Box::new(IndexScan::new(
                self.catalog.key_value_node.clone(),
                ranges,
            )))
        }
    }
}
