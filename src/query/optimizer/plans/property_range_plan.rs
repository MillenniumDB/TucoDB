use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, KeyId, NodeId};
use crate::catalog::{GraphCatalog, Value, ValueDiskType};
use crate::error::Result;
use crate::query::executor::binding_id_iter::assign_range::{AssignRange, Term, TermRange};
use crate::query::executor::binding_id_iter::{
    BindingIdIter, EmptyBindingIdIter, IndexScan, ProfiledBindingIdIter, UnionBindingIdIter,
};
use crate::query::explain::PlanEstimate;
use crate::query::logical::pattern::{PropertyBound, VarOr};
use crate::query::optimizer::plan::{Plan, check_set_input_var, get_assign_range_var_or};
use crate::query::var::Var;

/// Computes inclusive `[min_rec, max_rec]` 9-byte ranges for a numeric property bound
/// across both `ValueDiskType::Integer` and `ValueDiskType::Double` tags (so MQL's
/// cross-type `Int`/`Double` comparison semantics are preserved accurately).
fn build_numeric_value_ranges(
    min: Option<&PropertyBound>,
    max: Option<&PropertyBound>,
) -> Vec<([u8; 9], [u8; 9])> {
    let mut ranges = Vec::with_capacity(2);

    // 1. Integer tag range
    let mut int_min: Option<i64> = Some(i64::MIN);
    if let Some(b) = min {
        int_min = match &b.value {
            Value::Int(v) => {
                if b.inclusive {
                    Some(*v)
                } else {
                    v.checked_add(1)
                }
            }
            Value::Double(d) => {
                if d.is_nan() {
                    None
                } else if *d <= i64::MIN as f64 {
                    Some(i64::MIN)
                } else if *d > i64::MAX as f64 {
                    None
                } else {
                    let c = d.ceil();
                    if !b.inclusive && c == *d {
                        (c as i64).checked_add(1)
                    } else {
                        Some(c as i64)
                    }
                }
            }
            _ => None,
        };
    }

    let mut int_max: Option<i64> = Some(i64::MAX);
    if let Some(b) = max {
        int_max = match &b.value {
            Value::Int(v) => {
                if b.inclusive {
                    Some(*v)
                } else {
                    v.checked_sub(1)
                }
            }
            Value::Double(d) => {
                if d.is_nan() {
                    None
                } else if *d >= i64::MAX as f64 {
                    Some(i64::MAX)
                } else if *d < i64::MIN as f64 {
                    None
                } else {
                    let f = d.floor();
                    if !b.inclusive && f == *d {
                        (f as i64).checked_sub(1)
                    } else {
                        Some(f as i64)
                    }
                }
            }
            _ => None,
        };
    }

    if let (Some(lo), Some(hi)) = (int_min, int_max)
        && lo <= hi
    {
        let mut rmin = [0u8; 9];
        let mut rmax = [0u8; 9];
        rmin[0] = ValueDiskType::Integer as u8;
        rmax[0] = ValueDiskType::Integer as u8;
        rmin[1..9].copy_from_slice(&Value::encode_sortable_i64(lo));
        rmax[1..9].copy_from_slice(&Value::encode_sortable_i64(hi));
        ranges.push((rmin, rmax));
    }

    // 2. Double tag range
    let dbl_min: Option<f64> = match min {
        None => Some(f64::NEG_INFINITY),
        Some(b) => {
            let base = match &b.value {
                Value::Int(v) => Some(*v as f64),
                Value::Double(d) if !d.is_nan() => Some(*d),
                _ => None,
            };
            base.and_then(|v| {
                if b.inclusive {
                    Some(v)
                } else if v == f64::INFINITY {
                    None
                } else {
                    Some(v.next_up())
                }
            })
        }
    };

    let dbl_max: Option<f64> = match max {
        None => Some(f64::INFINITY),
        Some(b) => {
            let base = match &b.value {
                Value::Int(v) => Some(*v as f64),
                Value::Double(d) if !d.is_nan() => Some(*d),
                _ => None,
            };
            base.and_then(|v| {
                if b.inclusive {
                    Some(v)
                } else if v == f64::NEG_INFINITY {
                    None
                } else {
                    Some(v.next_down())
                }
            })
        }
    };

    if let (Some(lo), Some(hi)) = (dbl_min, dbl_max)
        && lo <= hi
    {
        let mut rmin = [0u8; 9];
        let mut rmax = [0u8; 9];
        rmin[0] = ValueDiskType::Double as u8;
        rmax[0] = ValueDiskType::Double as u8;
        rmin[1..9].copy_from_slice(&Value::encode_sortable_f64(lo));
        rmax[1..9].copy_from_slice(&Value::encode_sortable_f64(hi));
        ranges.push((rmin, rmax));
    }

    ranges
}

fn format_bound(min: Option<&PropertyBound>, max: Option<&PropertyBound>) -> String {
    let lo = match min {
        Some(b) => format!("{}{}", if b.inclusive { "[" } else { "(" }, b.value),
        None => "(-inf".to_string(),
    };
    let hi = match max {
        Some(b) => format!("{}{}", b.value, if b.inclusive { "]" } else { ")" }),
        None => "+inf)".to_string(),
    };
    format!("{}, {}", lo, hi)
}

/// Index range scan plan for numeric node property range predicates (`?n.key >= a AND ?n.key < b`).
#[derive(Debug, Clone)]
pub struct NodePropertyRangePlan {
    catalog: Arc<GraphCatalog>,
    node: VarOr<NodeId>,
    key: KeyId,
    min: Option<PropertyBound>,
    max: Option<PropertyBound>,
    node_assigned: bool,
}

impl NodePropertyRangePlan {
    pub fn new(
        catalog: Arc<GraphCatalog>,
        node: VarOr<NodeId>,
        key: KeyId,
        min: Option<PropertyBound>,
        max: Option<PropertyBound>,
    ) -> Self {
        let node_assigned = !node.is_var();
        Self {
            catalog,
            node,
            key,
            min,
            max,
            node_assigned,
        }
    }
}

impl NodePropertyRangePlan {
    fn build_iter(&self, profiled: bool) -> Result<Box<dyn BindingIdIter>> {
        let value_ranges = build_numeric_value_ranges(self.min.as_ref(), self.max.as_ref());
        if value_ranges.is_empty() {
            let empty: Box<dyn BindingIdIter> = Box::new(EmptyBindingIdIter);
            return Ok(if profiled {
                Box::new(ProfiledBindingIdIter::new(empty))
            } else {
                empty
            });
        }

        let node_target = match &self.node {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(nid) => VarOr::Term(nid.to_6_bytes()),
        };
        let key_desc = self
            .catalog
            .get_key_name(self.key)
            .unwrap_or_else(|| format!("Key({})", self.key.id));
        let bound_desc = format_bound(self.min.as_ref(), self.max.as_ref());
        let estimate = Some(PlanEstimate::new(
            self.estimate_output_size(),
            self.estimate_cost(),
        ));

        let mut scans: Vec<Box<dyn BindingIdIter>> = Vec::with_capacity(value_ranges.len());
        for (rmin, rmax) in value_ranges {
            let tag_name = if rmin[0] == ValueDiskType::Integer as u8 {
                "Int"
            } else {
                "Double"
            };
            let scan: Box<dyn BindingIdIter> = if self.node_assigned {
                // node_key_value (19B): Node (6) + Key (4) + Value (9)
                let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                    get_assign_range_var_or::<19, 6>(&node_target, true, 0),
                    Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 6)),
                    Box::new(TermRange::<19, 9>::new(rmin, rmax, 10)),
                ];
                Box::new(IndexScan::with_explain(
                    self.catalog.node_key_value.clone(),
                    ranges,
                    format!(
                        "node_key_value [{}]: key={}, range={}",
                        tag_name, key_desc, bound_desc
                    ),
                    estimate,
                ))
            } else {
                // key_value_node (19B): Key (4) + Value (9) + Node (6)
                let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                    Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 0)),
                    Box::new(TermRange::<19, 9>::new(rmin, rmax, 4)),
                    get_assign_range_var_or::<19, 6>(&node_target, false, 13),
                ];
                Box::new(IndexScan::with_explain(
                    self.catalog.key_value_node.clone(),
                    ranges,
                    format!(
                        "key_value_node [{}]: key={}, range={}",
                        tag_name, key_desc, bound_desc
                    ),
                    estimate,
                ))
            };
            scans.push(if profiled {
                Box::new(ProfiledBindingIdIter::new(scan))
            } else {
                scan
            });
        }

        if scans.len() == 1 {
            Ok(scans.pop().unwrap())
        } else {
            let union: Box<dyn BindingIdIter> = Box::new(UnionBindingIdIter::with_explain(
                scans,
                format!("node property range: key={}, range={}", key_desc, bound_desc),
                estimate,
            ));
            Ok(if profiled {
                Box::new(ProfiledBindingIdIter::new(union))
            } else {
                union
            })
        }
    }
}

impl Plan for NodePropertyRangePlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        let total_nodes = self.catalog.node_count_estimation() as f64;
        let count = self.catalog.nodes_with_key_count(self.key) as f64;
        let selectivity = match (&self.min, &self.max) {
            (Some(_), Some(_)) => 0.25,
            _ => 0.4,
        };

        if self.node_assigned {
            if total_nodes == 0.0 {
                0.0
            } else {
                (count / total_nodes) * selectivity
            }
        } else {
            count * selectivity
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
        self.build_iter(false)
    }

    fn get_profiled_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        self.build_iter(true)
    }
}

/// Index range scan plan for numeric edge property range predicates (`?e.weight >= a`).
#[derive(Debug, Clone)]
pub struct EdgePropertyRangePlan {
    catalog: Arc<GraphCatalog>,
    edge: VarOr<EdgeId>,
    key: KeyId,
    min: Option<PropertyBound>,
    max: Option<PropertyBound>,
    edge_assigned: bool,
}

impl EdgePropertyRangePlan {
    pub fn new(
        catalog: Arc<GraphCatalog>,
        edge: VarOr<EdgeId>,
        key: KeyId,
        min: Option<PropertyBound>,
        max: Option<PropertyBound>,
    ) -> Self {
        let edge_assigned = !edge.is_var();
        Self {
            catalog,
            edge,
            key,
            min,
            max,
            edge_assigned,
        }
    }
    fn build_iter(&self, profiled: bool) -> Result<Box<dyn BindingIdIter>> {
        let value_ranges = build_numeric_value_ranges(self.min.as_ref(), self.max.as_ref());
        if value_ranges.is_empty() {
            let empty: Box<dyn BindingIdIter> = Box::new(EmptyBindingIdIter);
            return Ok(if profiled {
                Box::new(ProfiledBindingIdIter::new(empty))
            } else {
                empty
            });
        }

        let edge_target = match &self.edge {
            VarOr::Var(v) => VarOr::Var(v.clone()),
            VarOr::Term(eid) => VarOr::Term(eid.to_6_bytes()),
        };
        let key_desc = self
            .catalog
            .get_key_name(self.key)
            .unwrap_or_else(|| format!("Key({})", self.key.id));
        let bound_desc = format_bound(self.min.as_ref(), self.max.as_ref());
        let estimate = Some(PlanEstimate::new(
            self.estimate_output_size(),
            self.estimate_cost(),
        ));

        let mut scans: Vec<Box<dyn BindingIdIter>> = Vec::with_capacity(value_ranges.len());
        for (rmin, rmax) in value_ranges {
            let tag_name = if rmin[0] == ValueDiskType::Integer as u8 {
                "Int"
            } else {
                "Double"
            };
            let scan: Box<dyn BindingIdIter> = if self.edge_assigned {
                let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                    get_assign_range_var_or::<19, 6>(&edge_target, true, 0),
                    Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 6)),
                    Box::new(TermRange::<19, 9>::new(rmin, rmax, 10)),
                ];
                Box::new(IndexScan::with_explain(
                    self.catalog.edge_key_value.clone(),
                    ranges,
                    format!(
                        "edge_key_value [{}]: key={}, range={}",
                        tag_name, key_desc, bound_desc
                    ),
                    estimate,
                ))
            } else {
                let ranges: Vec<Box<dyn AssignRange<19>>> = vec![
                    Box::new(Term::<19, 4>::new(self.key.to_4_bytes(), 0)),
                    Box::new(TermRange::<19, 9>::new(rmin, rmax, 4)),
                    get_assign_range_var_or::<19, 6>(&edge_target, false, 13),
                ];
                Box::new(IndexScan::with_explain(
                    self.catalog.key_value_edge.clone(),
                    ranges,
                    format!(
                        "key_value_edge [{}]: key={}, range={}",
                        tag_name, key_desc, bound_desc
                    ),
                    estimate,
                ))
            };
            scans.push(if profiled {
                Box::new(ProfiledBindingIdIter::new(scan))
            } else {
                scan
            });
        }

        if scans.len() == 1 {
            Ok(scans.pop().unwrap())
        } else {
            let union: Box<dyn BindingIdIter> = Box::new(UnionBindingIdIter::with_explain(
                scans,
                format!("edge property range: key={}, range={}", key_desc, bound_desc),
                estimate,
            ));
            Ok(if profiled {
                Box::new(ProfiledBindingIdIter::new(union))
            } else {
                union
            })
        }
    }
}

impl Plan for EdgePropertyRangePlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        let total_edges = self.catalog.edge_count_estimation() as f64;
        let count = self.catalog.edges_with_key_count(self.key) as f64;
        let selectivity = match (&self.min, &self.max) {
            (Some(_), Some(_)) => 0.25,
            _ => 0.4,
        };

        if self.edge_assigned {
            if total_edges == 0.0 {
                0.0
            } else {
                (count / total_edges) * selectivity
            }
        } else {
            count * selectivity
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
