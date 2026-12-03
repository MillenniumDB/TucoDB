use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;

#[derive(Debug)]
pub struct IndexNestedLoopJoin {
    lhs: Box<dyn BindingIter>,
    rhs: Box<dyn BindingIter>,
    has_lhs: bool,
}

impl IndexNestedLoopJoin {
    pub fn new(lhs: Box<dyn BindingIter>, rhs: Box<dyn BindingIter>) -> Self {
        Self {
            lhs,
            rhs,
            has_lhs: false,
        }
    }
}

impl BindingIter for IndexNestedLoopJoin {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.lhs.begin(ctx)?;
        self.rhs.begin(ctx)?;
        self.has_lhs = self.lhs.next(ctx)?;
        Ok(())
    }

    fn reset(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.lhs.reset(ctx)?;
        self.has_lhs = self.lhs.next(ctx)?;
        if self.has_lhs {
            self.rhs.reset(ctx)?;
        }
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        while self.has_lhs {
            if self.rhs.next(ctx)? {
                return Ok(true);
            }
            self.has_lhs = self.lhs.next(ctx)?;
            if self.has_lhs {
                self.rhs.reset(ctx)?;
            }
        }
        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.lhs.assign_nulls(ctx);
        self.rhs.assign_nulls(ctx);
    }
}
