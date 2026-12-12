use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::{OperatorKind, PlanNode};
use crate::query::expr::BindingExpr;

#[derive(Debug)]
pub struct Filter {
    name: &'static str,
    child: Box<dyn BindingIter>,
    filters: Vec<Box<dyn BindingExpr>>,
}

impl Filter {
    pub fn new(child: Box<dyn BindingIter>, filters: Vec<Box<dyn BindingExpr>>) -> Self {
        Self {
            name: "Filter",
            child,
            filters,
        }
    }

    pub fn new_having(child: Box<dyn BindingIter>, filters: Vec<Box<dyn BindingExpr>>) -> Self {
        Self {
            name: "Having",
            child,
            filters,
        }
    }
}

impl BindingIter for Filter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.begin(ctx)
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            ctx.check_interrupted()?;
            if !self.child.next(ctx)? {
                return Ok(false);
            }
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
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.child.assign_nulls(ctx);
    }

    fn explain(&self) -> PlanNode {
        let preds: Vec<String> = self.filters.iter().map(|f| format!("{}", f)).collect();
        PlanNode::new(self.name)
            .with_details(preds.join(" AND "))
            .with_kind(OperatorKind::Filter)
            .with_child(self.child.explain())
    }
}
