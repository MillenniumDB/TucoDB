use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::catalog::ids::{EdgeId, LabelId, NodeId};
use crate::error::Result;
use crate::query::executor::binding_id_iter::assign_range::{AssignRange, EqualColumn};
use crate::query::executor::binding_id_iter::{BindingIdIter, IndexScan};
use crate::query::explain::PlanEstimate;
use crate::query::logical::pattern::VarOr;
use crate::query::optimizer::plan::{Plan, check_set_input_var, get_assign_range_var_or};
use crate::query::var::Var;

#[derive(Debug, Clone)]
pub struct EdgePlan {
    catalog: Arc<GraphCatalog>,
    from: VarOr<NodeId>,
    to: VarOr<NodeId>,
    label: VarOr<LabelId>,
    edge: VarOr<EdgeId>,
    from_assigned: bool,
    to_assigned: bool,
    label_assigned: bool,
    edge_assigned: bool,
}

impl EdgePlan {
    pub fn new(
        catalog: Arc<GraphCatalog>,
        from: VarOr<NodeId>,
        to: VarOr<NodeId>,
        label: VarOr<LabelId>,
        edge: VarOr<EdgeId>,
    ) -> Self {
        let from_assigned = !from.is_var();
        let to_assigned = !to.is_var();
        let label_assigned = !label.is_var();
        let edge_assigned = !edge.is_var();
        Self {
            catalog,
            from,
            to,
            label,
            edge,
            from_assigned,
            to_assigned,
            label_assigned,
            edge_assigned,
        }
    }
}

impl Plan for EdgePlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        let total_connections = self.catalog.edge_count_estimation() as f64;
        let mut heuristic_divisor = 1.0;

        if self.from_assigned {
            heuristic_divisor += 1.0;
        }
        if self.to_assigned {
            heuristic_divisor += 1.0;
        }

        if self.edge_assigned {
            return 1.0 / heuristic_divisor;
        }

        if self.from == self.to {
            heuristic_divisor += 3.0;
        }

        if self.label_assigned {
            if let VarOr::Term(lid) = self.label {
                let count = self.catalog.edges_with_label_count(lid) as f64;
                count / heuristic_divisor
            } else {
                heuristic_divisor += 2.0;
                total_connections / heuristic_divisor
            }
        } else {
            total_connections / heuristic_divisor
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
        if let VarOr::Var(v) = &self.label
            && !self.label_assigned
        {
            vars.insert(v.clone());
        }
        if let VarOr::Var(v) = &self.edge
            && !self.edge_assigned
        {
            vars.insert(v.clone());
        }
        vars
    }

    fn set_input_vars(&mut self, input_vars: &HashSet<Var>) {
        check_set_input_var(input_vars, &self.from, &mut self.from_assigned);
        check_set_input_var(input_vars, &self.to, &mut self.to_assigned);
        check_set_input_var(input_vars, &self.label, &mut self.label_assigned);
        check_set_input_var(input_vars, &self.edge, &mut self.edge_assigned);
    }

    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        let from_target = match &self.from {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
        };
        let to_target = match &self.to {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
        };
        let label_target = match &self.label {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(lid) => VarOr::Term(lid.to_4_bytes()),
        };
        let edge_target = match &self.edge {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(eid) => VarOr::Term(eid.to_6_bytes()),
        };

        let is_unbound_self_loop = !self.from_assigned && !self.to_assigned && self.from == self.to;

        let from_desc = match &self.from {
            VarOr::Var(v) => format!("{} [{}]", v, if self.from_assigned { "in" } else { "out" }),
            VarOr::Term(nid) => format!("Node({})", nid.id),
        };
        let to_desc = match &self.to {
            VarOr::Var(v) if is_unbound_self_loop => format!("{} [=from]", v),
            VarOr::Var(v) => format!("{} [{}]", v, if self.to_assigned { "in" } else { "out" }),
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
        let edge_desc = match &self.edge {
            VarOr::Var(v) => format!("{} [{}]", v, if self.edge_assigned { "in" } else { "out" }),
            VarOr::Term(eid) => format!("Edge({})", eid.id),
        };
        let estimate = Some(PlanEstimate::new(
            self.estimate_output_size(),
            self.estimate_cost(),
        ));

        if self.edge_assigned {
            // edge_from_to_label: Edge(0..6), From(6..12), To(12..18), Label(18..22)
            let to_range = if is_unbound_self_loop {
                Box::new(EqualColumn::<22, 6>::new(12, 6))
            } else {
                get_assign_range_var_or::<22, 6>(&to_target, self.to_assigned, 12)
            };
            let ranges: Vec<Box<dyn AssignRange<22>>> = vec![
                get_assign_range_var_or::<22, 6>(&edge_target, self.edge_assigned, 0),
                get_assign_range_var_or::<22, 6>(&from_target, self.from_assigned, 6),
                to_range,
                get_assign_range_var_or::<22, 4>(&label_target, self.label_assigned, 18),
            ];
            let desc = format!(
                "edge_from_to_label: edge={}, from={}, to={}, label={}",
                edge_desc, from_desc, to_desc, label_desc
            );
            Ok(Box::new(IndexScan::with_explain(
                self.catalog.edge_from_to_label.clone(),
                ranges,
                desc,
                estimate,
            )))
        } else if self.from_assigned {
            if self.label_assigned {
                // label_from_to_edge: Label(0..4), From(4..10), To(10..16), Edge(16..22)
                let ranges: Vec<Box<dyn AssignRange<22>>> = vec![
                    get_assign_range_var_or::<22, 4>(&label_target, self.label_assigned, 0),
                    get_assign_range_var_or::<22, 6>(&from_target, self.from_assigned, 4),
                    get_assign_range_var_or::<22, 6>(&to_target, self.to_assigned, 10),
                    get_assign_range_var_or::<22, 6>(&edge_target, self.edge_assigned, 16),
                ];
                let desc = format!(
                    "label_from_to_edge: label={}, from={}, to={}, edge={}",
                    label_desc, from_desc, to_desc, edge_desc
                );
                Ok(Box::new(IndexScan::with_explain(
                    self.catalog.label_from_to_edge.clone(),
                    ranges,
                    desc,
                    estimate,
                )))
            } else {
                // from_to_label_edge: From(0..6), To(6..12), Label(12..16), Edge(16..22)
                let ranges: Vec<Box<dyn AssignRange<22>>> = vec![
                    get_assign_range_var_or::<22, 6>(&from_target, self.from_assigned, 0),
                    get_assign_range_var_or::<22, 6>(&to_target, self.to_assigned, 6),
                    get_assign_range_var_or::<22, 4>(&label_target, self.label_assigned, 12),
                    get_assign_range_var_or::<22, 6>(&edge_target, self.edge_assigned, 16),
                ];
                let desc = format!(
                    "from_to_label_edge: from={}, to={}, label={}, edge={}",
                    from_desc, to_desc, label_desc, edge_desc
                );
                Ok(Box::new(IndexScan::with_explain(
                    self.catalog.from_to_label_edge.clone(),
                    ranges,
                    desc,
                    estimate,
                )))
            }
        } else if self.to_assigned {
            // to_label_from_edge: To(0..6), Label(6..10), From(10..16), Edge(16..22)
            let ranges: Vec<Box<dyn AssignRange<22>>> = vec![
                get_assign_range_var_or::<22, 6>(&to_target, self.to_assigned, 0),
                get_assign_range_var_or::<22, 4>(&label_target, self.label_assigned, 6),
                get_assign_range_var_or::<22, 6>(&from_target, self.from_assigned, 10),
                get_assign_range_var_or::<22, 6>(&edge_target, self.edge_assigned, 16),
            ];
            let desc = format!(
                "to_label_from_edge: to={}, label={}, from={}, edge={}",
                to_desc, label_desc, from_desc, edge_desc
            );
            Ok(Box::new(IndexScan::with_explain(
                self.catalog.to_label_from_edge.clone(),
                ranges,
                desc,
                estimate,
            )))
        } else {
            // label_from_to_edge: Label(0..4), From(4..10), To(10..16), Edge(16..22)
            let to_range = if is_unbound_self_loop {
                Box::new(EqualColumn::<22, 6>::new(10, 4))
            } else {
                get_assign_range_var_or::<22, 6>(&to_target, self.to_assigned, 10)
            };
            let ranges: Vec<Box<dyn AssignRange<22>>> = vec![
                get_assign_range_var_or::<22, 4>(&label_target, self.label_assigned, 0),
                get_assign_range_var_or::<22, 6>(&from_target, self.from_assigned, 4),
                to_range,
                get_assign_range_var_or::<22, 6>(&edge_target, self.edge_assigned, 16),
            ];
            let desc = format!(
                "label_from_to_edge: label={}, from={}, to={}, edge={}",
                label_desc, from_desc, to_desc, edge_desc
            );
            Ok(Box::new(IndexScan::with_explain(
                self.catalog.label_from_to_edge.clone(),
                ranges,
                desc,
                estimate,
            )))
        }
    }
}
