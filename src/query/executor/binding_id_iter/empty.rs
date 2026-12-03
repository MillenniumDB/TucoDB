use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::explain::PlanNode;

#[derive(Clone, Debug, Default)]
pub struct EmptyBindingIdIter;

impl BindingIdIter for EmptyBindingIdIter {
    fn begin(&mut self, _ctx: &mut ExecutionContext) -> Result<()> {
        Ok(())
    }

    fn next(&mut self, _ctx: &mut ExecutionContext) -> Result<bool> {
        Ok(false)
    }

    fn assign_nulls(&mut self, _ctx: &mut ExecutionContext) {}

    fn explain(&self) -> PlanNode {
        PlanNode::new("EmptyId")
    }
}
