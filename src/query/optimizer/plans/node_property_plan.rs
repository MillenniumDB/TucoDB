use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::ids::{KeyId, NodeId};
use crate::catalog::{DateTime, GraphCatalog, Value, ValueDiskType};
use crate::error::Result;
use crate::query::executor::binding_id_iter::assign_range::{AssignRange, Term, TermRange};
use crate::query::executor::binding_id_iter::{BindingIdIter, IndexScan};
use crate::query::explain::PlanEstimate;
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

        let node_desc = match &self.node {
            VarOr::Var(v) => format!("{} [{}]", v, if self.node_assigned { "in" } else { "out" }),
            VarOr::Term(nid) => format!("Node({})", nid.id),
        };
        let key_desc = self
            .catalog
            .get_key_name(self.key)
            .unwrap_or_else(|| format!("Key({})", self.key.id));
        let val_desc = Value::from_record(&self.value, |off| self.catalog.get_ext_bytes(off))
            .map(|v| match v {
                Value::String(s) => format!("\"{}\"", s),
                other => format!("{}", other),
            })
            .unwrap_or_else(|_| "<val>".to_string());
        let estimate = Some(PlanEstimate::new(
            self.estimate_output_size(),
            self.estimate_cost(),
        ));

        let val_range = |pos: usize| -> Box<dyn AssignRange<19>> {
            if self.value[0] == ValueDiskType::DateTime as u8
                && let Ok(dt) = DateTime::from_bytes(self.value[1..9].try_into().unwrap())
            {
                let (min_dt, max_dt) = dt.timeline_range_bytes();
                let mut min_rec = [0u8; 9];
                let mut max_rec = [0u8; 9];
                min_rec[0] = ValueDiskType::DateTime as u8;
                max_rec[0] = ValueDiskType::DateTime as u8;
                min_rec[1..9].copy_from_slice(&min_dt);
                max_rec[1..9].copy_from_slice(&max_dt);
                return Box::new(TermRange::<19, 9>::new(min_rec, max_rec, pos));
            }
            Box::new(Term::<19, 9>::new(*self.value.as_bytes(), pos))
        };

        if self.node_assigned {
            // node_key_value (19B): Node (6) + Key (4) + Value (9)
            let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                get_assign_range_var_or::<19, 6>(&node_target, self.node_assigned, 0),
                Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 6)),
                val_range(10),
            ];
            let desc = format!(
                "node_key_value: node={}, key={}, value={}",
                node_desc, key_desc, val_desc
            );
            Ok(Box::new(IndexScan::with_explain(
                self.catalog.node_key_value.clone(),
                ranges,
                desc,
                estimate,
            )))
        } else {
            // key_value_node (19B): Key (4) + Value (9) + Node (6)
            let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 0)),
                val_range(4),
                get_assign_range_var_or::<19, 6>(&node_target, self.node_assigned, 13),
            ];
            let desc = format!(
                "key_value_node: key={}, value={}, node={}",
                key_desc, val_desc, node_desc
            );
            Ok(Box::new(IndexScan::with_explain(
                self.catalog.key_value_node.clone(),
                ranges,
                desc,
                estimate,
            )))
        }
    }
}
