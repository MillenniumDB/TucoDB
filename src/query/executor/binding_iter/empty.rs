use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;

#[derive(Debug, Default)]
pub struct EmptyBindingIter;

impl EmptyBindingIter {
    pub fn new() -> Self {
        Self
    }
}

impl BindingIter for EmptyBindingIter {
    fn begin(&mut self, _ctx: &mut ExecutionContext) -> Result<()> {
        Ok(())
    }

    fn reset(&mut self, _ctx: &mut ExecutionContext) -> Result<()> {
        Ok(())
    }

    fn next(&mut self, _ctx: &mut ExecutionContext) -> Result<bool> {
        Ok(false)
    }

    fn assign_nulls(&mut self, _ctx: &mut ExecutionContext) {}
}
