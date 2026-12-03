use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;

#[derive(Debug)]
pub struct Slice {
    child: Box<dyn BindingIter>,
    offset: usize,
    limit: usize,
    current_offset: usize,
    yielded_count: usize,
}

impl Slice {
    pub fn new(child: Box<dyn BindingIter>, offset: usize, limit: usize) -> Self {
        Self {
            child,
            offset,
            limit,
            current_offset: 0,
            yielded_count: 0,
        }
    }
}

impl BindingIter for Slice {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.begin(ctx)?;
        self.reset(ctx)
    }

    fn reset(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.reset(ctx)?;
        self.current_offset = 0;
        self.yielded_count = 0;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        while self.current_offset < self.offset {
            if !self.child.next(ctx)? {
                return Ok(false);
            }
            self.current_offset += 1;
        }

        if self.yielded_count >= self.limit {
            return Ok(false);
        }

        if self.child.next(ctx)? {
            self.yielded_count += 1;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.child.assign_nulls(ctx);
    }
}
