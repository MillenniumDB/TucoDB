use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;

#[derive(Clone, Debug, Default)]
pub struct EmptyBindingIdIter;

impl BindingIdIter for EmptyBindingIdIter {
    fn begin(&mut self, _ctx: &mut ExecutionContext) -> Result<()> {
        Ok(())
    }

    fn next(&mut self, _ctx: &mut ExecutionContext) -> Result<bool> {
        Ok(false)
    }

    fn reset(&mut self, _ctx: &mut ExecutionContext) -> Result<()> {
        Ok(())
    }

    fn assign_nulls(&mut self, _ctx: &mut ExecutionContext) {}
}
