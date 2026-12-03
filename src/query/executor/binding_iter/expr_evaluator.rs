use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::expr::BindingExpr;
use crate::query::var::Var;

#[derive(Debug)]
pub struct ExprEvaluator {
    child: Box<dyn BindingIter>,
    exprs: Vec<(Var, Box<dyn BindingExpr>)>,
}

impl ExprEvaluator {
    pub fn new(child: Box<dyn BindingIter>, exprs: Vec<(Var, Box<dyn BindingExpr>)>) -> Self {
        Self { child, exprs }
    }
}

impl BindingIter for ExprEvaluator {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.begin(ctx)
    }

    fn reset(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.reset(ctx)
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.child.next(ctx)? {
            for (var, expr) in &self.exprs {
                let val = expr.eval(ctx)?;
                ctx.binding.set(var, val.into_owned());
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        for (var, _) in &self.exprs {
            ctx.binding.set(var, Value::Null);
        }
        self.child.assign_nulls(ctx);
    }
}
