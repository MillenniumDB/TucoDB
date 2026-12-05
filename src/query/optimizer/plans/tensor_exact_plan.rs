use std::collections::HashSet;

use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::explain::{PlanEstimate, PlanNode};
use crate::query::optimizer::plan::Plan;
use crate::query::var::Var;

#[derive(Debug)]
struct FixedIdListIter {
    var: Var,
    ids: Vec<u64>,
    var_assigned: bool,
    pos: usize,
    checked: bool,
    desc: String,
    estimate: Option<PlanEstimate>,
}

impl BindingIdIter for FixedIdListIter {
    fn begin(&mut self, _ctx: &mut ExecutionContext) -> Result<()> {
        self.pos = 0;
        self.checked = false;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.var_assigned {
            if self.checked {
                return Ok(false);
            }
            self.checked = true;
            let bound_id = ctx.binding_id.read6(self.var.binding_id_pos);
            Ok(self.ids.binary_search(&bound_id).is_ok())
        } else {
            if self.pos >= self.ids.len() {
                return Ok(false);
            }
            let id = self.ids[self.pos];
            self.pos += 1;
            let bytes = [
                ((id >> 40) & 0xFF) as u8,
                ((id >> 32) & 0xFF) as u8,
                ((id >> 24) & 0xFF) as u8,
                ((id >> 16) & 0xFF) as u8,
                ((id >> 8) & 0xFF) as u8,
                (id & 0xFF) as u8,
            ];
            ctx.binding_id
                .write_bytes::<6>(self.var.binding_id_pos, &bytes);
            Ok(true)
        }
    }

    fn assign_nulls(&mut self, _ctx: &mut ExecutionContext) {}

    fn explain(&self) -> PlanNode {
        PlanNode::new("TensorExactLookup")
            .with_details(self.desc.clone())
            .with_estimate(self.estimate)
    }
}

/// Physical plan for exact inline tensor property lookups (`{emb: tensorFloat("...")}`),
/// backed by pre-verified entity IDs from `GraphCatalog::find_entities_with_tensor_property`.
#[derive(Debug, Clone)]
pub struct TensorExactPlan {
    var: Var,
    key_name: String,
    ids: Vec<u64>,
    var_assigned: bool,
}

impl TensorExactPlan {
    pub fn new(var: Var, key_name: impl Into<String>, ids: Vec<u64>) -> Self {
        Self {
            var,
            key_name: key_name.into(),
            ids,
            var_assigned: false,
        }
    }
}

impl Plan for TensorExactPlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        if self.var_assigned {
            if self.ids.is_empty() { 0.0 } else { 1.0 }
        } else {
            self.ids.len() as f64
        }
    }

    fn get_vars(&self) -> HashSet<Var> {
        let mut s = HashSet::new();
        if !self.var_assigned {
            s.insert(self.var.clone());
        }
        s
    }

    fn set_input_vars(&mut self, input_vars: &HashSet<Var>) {
        if input_vars.contains(&self.var) {
            self.var_assigned = true;
        }
    }

    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        let desc = format!(
            "{}.{} ({} matches)",
            self.var,
            self.key_name,
            self.ids.len()
        );
        let estimate = Some(PlanEstimate::new(
            self.estimate_output_size(),
            self.estimate_cost(),
        ));
        Ok(Box::new(FixedIdListIter {
            var: self.var.clone(),
            ids: self.ids.clone(),
            var_assigned: self.var_assigned,
            pos: 0,
            checked: false,
            desc,
            estimate,
        }))
    }
}
