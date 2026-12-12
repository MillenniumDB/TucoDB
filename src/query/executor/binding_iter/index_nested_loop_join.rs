use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::var::Var;

#[derive(Debug)]
pub struct IndexNestedLoopJoin {
    lhs: Box<dyn BindingIter>,
    rhs: Box<dyn BindingIter>,
    /// Variables bound by `rhs` (and not by `lhs`) that `lhs` references before `rhs` runs.
    /// Must be reset to `Value::Null` before advancing `lhs` so stale `rhs` values from a
    /// previous outer iteration never leak into `lhs` expressions (e.g. `WHERE ?b IS NULL`).
    reset_vars: Vec<Var>,
    has_lhs: bool,
}

impl IndexNestedLoopJoin {
    pub fn new(lhs: Box<dyn BindingIter>, rhs: Box<dyn BindingIter>) -> Self {
        Self::with_reset_vars(lhs, rhs, Vec::new())
    }

    pub fn with_reset_vars(
        lhs: Box<dyn BindingIter>,
        rhs: Box<dyn BindingIter>,
        reset_vars: Vec<Var>,
    ) -> Self {
        Self {
            lhs,
            rhs,
            reset_vars,
            has_lhs: false,
        }
    }

    #[inline]
    fn clear_reset_vars(&self, ctx: &mut ExecutionContext) {
        for var in &self.reset_vars {
            ctx.binding.set(var, Value::Null);
        }
    }
}

impl BindingIter for IndexNestedLoopJoin {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.clear_reset_vars(ctx);
        self.lhs.begin(ctx)?;
        self.has_lhs = self.lhs.next(ctx)?;
        if self.has_lhs {
            self.rhs.begin(ctx)?;
        }
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        while self.has_lhs {
            ctx.check_interrupted()?;
            if self.rhs.next(ctx)? {
                return Ok(true);
            }
            self.clear_reset_vars(ctx);
            self.has_lhs = self.lhs.next(ctx)?;
            if self.has_lhs {
                self.rhs.begin(ctx)?;
            }
        }
        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.lhs.assign_nulls(ctx);
        self.rhs.assign_nulls(ctx);
    }

    fn explain(&self) -> PlanNode {
        PlanNode::new("IndexNestedLoopJoin")
            .with_children(vec![self.lhs.explain(), self.rhs.explain()])
    }
}
