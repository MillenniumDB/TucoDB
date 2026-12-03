use std::collections::HashSet;

use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::var::Var;

#[derive(Debug)]
pub struct DistinctHash {
    child: Box<dyn BindingIter>,
    projected_vars: Vec<Var>,
    seen: HashSet<Vec<Value>>,
}

impl DistinctHash {
    pub fn new(child: Box<dyn BindingIter>, projected_vars: Vec<Var>) -> Self {
        Self {
            child,
            projected_vars,
            seen: HashSet::new(),
        }
    }
}

impl BindingIter for DistinctHash {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.seen.clear();
        self.child.begin(ctx)
    }

    fn reset(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.seen.clear();
        self.child.reset(ctx)
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        while self.child.next(ctx)? {
            let key: Vec<Value> = self
                .projected_vars
                .iter()
                .map(|v| ctx.binding.get(v).clone())
                .collect();

            if self.seen.insert(key) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.child.assign_nulls(ctx);
    }
}
