use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::explain::{PlanEstimate, PlanNode};

#[derive(Debug)]
pub struct IndexNestedLoopJoinId {
    lhs: Box<dyn BindingIdIter>,
    rhs: Box<dyn BindingIdIter>,
    lhs_has_next: bool,
    estimate: Option<PlanEstimate>,
}

impl IndexNestedLoopJoinId {
    pub fn new(lhs: Box<dyn BindingIdIter>, rhs: Box<dyn BindingIdIter>) -> Self {
        Self {
            lhs,
            rhs,
            lhs_has_next: false,
            estimate: None,
        }
    }

    pub fn with_estimate(
        lhs: Box<dyn BindingIdIter>,
        rhs: Box<dyn BindingIdIter>,
        estimate: PlanEstimate,
    ) -> Self {
        Self {
            lhs,
            rhs,
            lhs_has_next: false,
            estimate: Some(estimate),
        }
    }
}

impl BindingIdIter for IndexNestedLoopJoinId {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.lhs.begin(ctx)?;
        self.lhs_has_next = self.lhs.next(ctx)?;
        if self.lhs_has_next {
            self.rhs.begin(ctx)?;
        }
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            ctx.check_interrupted()?;
            if !self.lhs_has_next {
                return Ok(false);
            }
            if self.rhs.next(ctx)? {
                return Ok(true);
            }
            self.lhs_has_next = self.lhs.next(ctx)?;
            if self.lhs_has_next {
                self.rhs.begin(ctx)?;
            }
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.lhs.assign_nulls(ctx);
        self.rhs.assign_nulls(ctx);
    }

    fn explain(&self) -> PlanNode {
        PlanNode::new("IndexNestedLoopJoinId")
            .with_estimate(self.estimate)
            .with_children(vec![self.lhs.explain(), self.rhs.explain()])
    }
}
