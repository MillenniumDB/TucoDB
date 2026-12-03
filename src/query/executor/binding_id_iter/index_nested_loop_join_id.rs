use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;

#[derive(Debug)]
pub struct IndexNestedLoopJoinId {
    lhs: Box<dyn BindingIdIter>,
    rhs: Box<dyn BindingIdIter>,
    lhs_has_next: bool,
}

impl IndexNestedLoopJoinId {
    pub fn new(lhs: Box<dyn BindingIdIter>, rhs: Box<dyn BindingIdIter>) -> Self {
        Self {
            lhs,
            rhs,
            lhs_has_next: false,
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
            if !self.lhs_has_next {
                return Ok(false);
            }
            if self.rhs.next(ctx)? {
                return Ok(true);
            }
            self.lhs_has_next = self.lhs.next(ctx)?;
            if self.lhs_has_next {
                self.rhs.reset(ctx)?;
            }
        }
    }

    fn reset(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.lhs.reset(ctx)?;
        self.lhs_has_next = self.lhs.next(ctx)?;
        if self.lhs_has_next {
            self.rhs.reset(ctx)?;
        }
        Ok(())
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.lhs.assign_nulls(ctx);
        self.rhs.assign_nulls(ctx);
    }
}
