use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::catalog::ids::{LabelId, NodeId};
use crate::error::Result;
use crate::query::executor::binding_id_iter::assign_range::AssignRange;
use crate::query::executor::binding_id_iter::{BindingIdIter, IndexScan};
use crate::query::explain::PlanEstimate;
use crate::query::logical::pattern::VarOr;
use crate::query::optimizer::plan::{Plan, check_set_input_var, get_assign_range_var_or};
use crate::query::var::Var;

#[derive(Debug, Clone)]
pub struct NodeLabelPlan {
    catalog: Arc<GraphCatalog>,
    node: VarOr<NodeId>,
    label: VarOr<LabelId>,
    node_assigned: bool,
    label_assigned: bool,
}

impl NodeLabelPlan {
    pub fn new(catalog: Arc<GraphCatalog>, node: VarOr<NodeId>, label: VarOr<LabelId>) -> Self {
        let node_assigned = !node.is_var();
        let label_assigned = !label.is_var();
        Self {
            catalog,
            node,
            label,
            node_assigned,
            label_assigned,
        }
    }
}

impl Plan for NodeLabelPlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        let total_nodes = self.catalog.node_count_estimation() as f64;
        let total_labels = self.catalog.node_labels_count_estimation() as f64;

        if total_nodes == 0.0 {
            return 0.0;
        }

        if self.label_assigned {
            let label_count = if let VarOr::Term(lid) = self.label {
                self.catalog.nodes_with_label_count(lid) as f64
            } else {
                total_labels / 10.0
            };

            if self.node_assigned {
                label_count / total_nodes
            } else {
                label_count
            }
        } else if self.node_assigned {
            total_labels / total_nodes
        } else {
            total_nodes
        }
    }

    fn get_vars(&self) -> HashSet<Var> {
        let mut vars = HashSet::new();
        if let VarOr::Var(v) = &self.node
            && !self.node_assigned
        {
            vars.insert(v.clone());
        }
        if let VarOr::Var(v) = &self.label
            && !self.label_assigned
        {
            vars.insert(v.clone());
        }
        vars
    }

    fn set_input_vars(&mut self, input_vars: &HashSet<Var>) {
        check_set_input_var(input_vars, &self.node, &mut self.node_assigned);
        check_set_input_var(input_vars, &self.label, &mut self.label_assigned);
    }

    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        let node_target = match &self.node {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
        };
        let label_target = match &self.label {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(lid) => VarOr::Term(lid.to_4_bytes()),
        };

        let node_desc = match &self.node {
            VarOr::Var(v) => format!("{} [{}]", v, if self.node_assigned { "in" } else { "out" }),
            VarOr::Term(nid) => format!("Node({})", nid.id),
        };
        let label_desc = match &self.label {
            VarOr::Var(v) => format!(
                "{} [{}]",
                v,
                if self.label_assigned { "in" } else { "out" }
            ),
            VarOr::Term(lid) => self
                .catalog
                .get_label_name(*lid)
                .map(|name| format!(":{}", name))
                .unwrap_or_else(|| format!(":Label({})", lid.id)),
        };
        let estimate = Some(PlanEstimate::new(
            self.estimate_output_size(),
            self.estimate_cost(),
        ));

        if self.node_assigned {
            let ranges: Vec<Box<dyn AssignRange<10>>> = vec![
                get_assign_range_var_or::<10, 6>(&node_target, self.node_assigned, 0),
                get_assign_range_var_or::<10, 4>(&label_target, self.label_assigned, 6),
            ];
            let desc = format!("node_label: node={}, label={}", node_desc, label_desc);
            Ok(Box::new(IndexScan::with_explain(
                self.catalog.node_label.clone(),
                ranges,
                desc,
                estimate,
            )))
        } else {
            let ranges: Vec<Box<dyn AssignRange<10>>> = vec![
                get_assign_range_var_or::<10, 4>(&label_target, self.label_assigned, 0),
                get_assign_range_var_or::<10, 6>(&node_target, self.node_assigned, 4),
            ];
            let desc = format!("label_node: label={}, node={}", label_desc, node_desc);
            Ok(Box::new(IndexScan::with_explain(
                self.catalog.label_node.clone(),
                ranges,
                desc,
                estimate,
            )))
        }
    }
}
