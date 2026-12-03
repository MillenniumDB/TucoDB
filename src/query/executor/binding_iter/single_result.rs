use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;

#[derive(Debug, Default)]
pub struct SingleResultBindingIter {
    returned: bool,
}

impl SingleResultBindingIter {
    pub fn new() -> Self {
        Self::default()
    }
}

impl BindingIter for SingleResultBindingIter {
    fn begin(&mut self, _ctx: &mut ExecutionContext) -> Result<()> {
        self.returned = false;
        Ok(())
    }

    fn reset(&mut self, _ctx: &mut ExecutionContext) -> Result<()> {
        self.returned = false;
        Ok(())
    }

    fn next(&mut self, _ctx: &mut ExecutionContext) -> Result<bool> {
        if self.returned {
            Ok(false)
        } else {
            self.returned = true;
            Ok(true)
        }
    }

    fn assign_nulls(&mut self, _ctx: &mut ExecutionContext) {}
}
