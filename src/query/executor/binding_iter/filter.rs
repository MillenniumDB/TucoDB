use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::expr::BindingExpr;

#[derive(Debug)]
pub struct Filter {
    child: Box<dyn BindingIter>,
    filters: Vec<Box<dyn BindingExpr>>,
}

impl Filter {
    pub fn new(child: Box<dyn BindingIter>, filters: Vec<Box<dyn BindingExpr>>) -> Self {
        Self { child, filters }
    }
}

impl BindingIter for Filter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.begin(ctx)
    }

    fn reset(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.reset(ctx)
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        while self.child.next(ctx)? {
            let mut pass = true;
            for f in &self.filters {
                if !f.eval_bool(ctx)? {
                    pass = false;
                    break;
                }
            }
            if pass {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.child.assign_nulls(ctx);
    }
}
