use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, KeyId};
use crate::catalog::{GraphCatalog, Value};
use crate::error::Result;
use crate::query::executor::binding_id_iter::assign_range::{AssignRange, Term, TermRange};
use crate::query::executor::binding_id_iter::{
    BindingIdIter, EmptyBindingIdIter, IndexScan, ProfiledBindingIdIter, UnionBindingIdIter,
};
use crate::query::explain::PlanEstimate;
use crate::query::logical::pattern::VarOr;
use crate::query::optimizer::plan::{Plan, check_set_input_var, get_assign_range_var_or};
use crate::query::optimizer::plans::property_eq::{
    ValueRange, is_point, retain_present_ranges, value_tag_label,
};
use crate::query::var::Var;
use crate::storage::bplus_tree::Record;

#[derive(Debug, Clone)]
pub struct EdgePropertyPlan {
    catalog: Arc<GraphCatalog>,
    edge: VarOr<EdgeId>,
    key: KeyId,
    /// Value ranges equal to the pattern's value (see `property_eq::equality_value_ranges`).
    values: Vec<ValueRange>,
    edge_assigned: bool,
}

impl EdgePropertyPlan {
    pub fn new(
        catalog: Arc<GraphCatalog>,
        edge: VarOr<EdgeId>,
        key: KeyId,
        values: Vec<ValueRange>,
    ) -> Self {
        let edge_assigned = !edge.is_var();
        Self {
            catalog,
            edge,
            key,
            values,
            edge_assigned,
        }
    }
}

impl EdgePropertyPlan {
    fn build_iter(&self, profiled: bool) -> Result<Box<dyn BindingIdIter>> {
        let wrap = |it: Box<dyn BindingIdIter>| -> Box<dyn BindingIdIter> {
            if profiled {
                Box::new(ProfiledBindingIdIter::new(it))
            } else {
                it
            }
        };
        // Skip encodings this key never stores (usually all but one numeric type).
        let mut values = self.values.clone();
        retain_present_ranges(&self.catalog.key_value_edge, self.key, &mut values)?;
        if values.is_empty() {
            return Ok(wrap(Box::new(EmptyBindingIdIter)));
        }

        let edge_target = match &self.edge {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(eid) => VarOr::Term(eid.to_6_bytes()),
        };
        let edge_desc = match &self.edge {
            VarOr::Var(v) => format!("{} [{}]", v, if self.edge_assigned { "in" } else { "out" }),
            VarOr::Term(eid) => format!("Edge({})", eid.id),
        };
        let key_desc = self
            .catalog
            .get_key_name(self.key)
            .unwrap_or_else(|| format!("Key({})", self.key.id));
        let val_desc = Value::from_record(&Record::new(self.values[0].0), |off| {
            self.catalog.get_ext_bytes(off)
        })
        .map(|v| match v {
            Value::String(s) => format!("\"{}\"", s),
            other => format!("{}", other),
        })
        .unwrap_or_else(|_| "<val>".to_string());
        let estimate = Some(PlanEstimate::new(
            self.estimate_output_size(),
            self.estimate_cost(),
        ));
        let multi = values.len() > 1;

        let val_range = |range: &ValueRange, pos: usize| -> Box<dyn AssignRange<19>> {
            if is_point(range) {
                Box::new(Term::<19, 9>::new(range.0, pos))
            } else {
                Box::new(TermRange::<19, 9>::new(range.0, range.1, pos))
            }
        };

        let mut scans: Vec<Box<dyn BindingIdIter>> = Vec::with_capacity(values.len());
        for range in &values {
            let tag = if multi {
                format!(" [{}]", value_tag_label(range))
            } else {
                String::new()
            };
            let scan: Box<dyn BindingIdIter> = if self.edge_assigned {
                // edge_key_value (19B): Edge (6) + Key (4) + Value (9)
                let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                    get_assign_range_var_or::<19, 6>(&edge_target, self.edge_assigned, 0),
                    Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 6)),
                    val_range(range, 10),
                ];
                Box::new(IndexScan::with_explain(
                    self.catalog.edge_key_value.clone(),
                    ranges,
                    format!(
                        "edge_key_value{}: edge={}, key={}, value={}",
                        tag, edge_desc, key_desc, val_desc
                    ),
                    estimate,
                ))
            } else {
                // key_value_edge (19B): Key (4) + Value (9) + Edge (6)
                let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                    Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 0)),
                    val_range(range, 4),
                    get_assign_range_var_or::<19, 6>(&edge_target, self.edge_assigned, 13),
                ];
                Box::new(IndexScan::with_explain(
                    self.catalog.key_value_edge.clone(),
                    ranges,
                    format!(
                        "key_value_edge{}: key={}, value={}, edge={}",
                        tag, key_desc, val_desc, edge_desc
                    ),
                    estimate,
                ))
            };
            scans.push(wrap(scan));
        }
        if scans.len() == 1 {
            return Ok(scans.pop().unwrap());
        }
        Ok(wrap(Box::new(
            UnionBindingIdIter::with_explain(
                scans,
                format!(
                    "edge property equality: key={}, value={}",
                    key_desc, val_desc
                ),
                estimate,
            )
            .with_name("PropertyEqualityScan"),
        )))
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
        self.build_iter(false)
    }

    fn get_profiled_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        self.build_iter(true)
    }
}
