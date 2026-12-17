use std::collections::HashSet;

use crate::error::Result;
use crate::query::executor::binding_id_iter::{
    BindingIdIter, IndexNestedLoopJoinId, ProfiledBindingIdIter,
};
use crate::query::explain::PlanEstimate;
use crate::query::optimizer::plan::Plan;
use crate::query::var::Var;

#[derive(Debug, Clone)]
pub struct IndexNestedLoopPlan {
    lhs: Box<dyn Plan>,
    rhs: Box<dyn Plan>,
    estimated_output_size: f64,
    estimated_cost: f64,
}

impl IndexNestedLoopPlan {
    pub fn new(lhs: Box<dyn Plan>, mut rhs: Box<dyn Plan>) -> Self {
        rhs.set_input_vars(&lhs.get_vars());
        let lhs_output_size = lhs.estimate_output_size();
        let estimated_output_size = lhs_output_size * rhs.estimate_output_size();
        let estimated_cost = if lhs_output_size > 1.0 {
            lhs.estimate_cost() + (lhs_output_size * rhs.estimate_cost())
        } else {
            lhs.estimate_cost() + rhs.estimate_cost()
        };

        Self {
            lhs,
            rhs,
            estimated_output_size,
            estimated_cost,
        }
    }
}

impl Plan for IndexNestedLoopPlan {
    fn clone_box(&self) -> Box<dyn Plan> {
        Box::new(self.clone())
    }

    fn estimate_output_size(&self) -> f64 {
        self.estimated_output_size
    }

    fn estimate_cost(&self) -> f64 {
        self.estimated_cost
    }

    fn get_vars(&self) -> HashSet<Var> {
        let mut vars = self.lhs.get_vars();
        for v in self.rhs.get_vars() {
            vars.insert(v);
        }
        vars
    }

    fn set_input_vars(&mut self, _input_vars: &HashSet<Var>) {
        panic!("NestedLoop only works for left deep plans.");
    }

    fn get_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        let est = PlanEstimate::new(self.estimated_output_size, self.estimated_cost);
        let lhs_vars = self.lhs.get_vars();
        if self.lhs.estimate_output_size() > 1.0 && self.rhs.can_use_ms_bfs_join(&lhs_vars) {
            return self
                .rhs
                .build_ms_bfs_join(self.lhs.get_iter()?, &lhs_vars, est);
        }
        Ok(Box::new(IndexNestedLoopJoinId::with_estimate(
            self.lhs.get_iter()?,
            self.rhs.get_iter()?,
            est,
        )))
    }

    fn get_profiled_iter(&self) -> Result<Box<dyn BindingIdIter>> {
        let est = PlanEstimate::new(self.estimated_output_size, self.estimated_cost);
        let lhs_vars = self.lhs.get_vars();
        if self.lhs.estimate_output_size() > 1.0 && self.rhs.can_use_ms_bfs_join(&lhs_vars) {
            let ms_join =
                self.rhs
                    .build_ms_bfs_join(self.lhs.get_profiled_iter()?, &lhs_vars, est)?;
            return Ok(Box::new(ProfiledBindingIdIter::new(ms_join)));
        }
        let join = IndexNestedLoopJoinId::with_estimate(
            self.lhs.get_profiled_iter()?,
            self.rhs.get_profiled_iter()?,
            est,
        );
        Ok(Box::new(ProfiledBindingIdIter::new(Box::new(join))))
    }
}
