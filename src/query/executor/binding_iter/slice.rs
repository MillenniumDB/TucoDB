use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::{OperatorKind, PlanNode};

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
        self.current_offset = 0;
        self.yielded_count = 0;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        while self.current_offset < self.offset {
            ctx.check_interrupted()?;
            if !self.child.next(ctx)? {
                return Ok(false);
            }
            self.current_offset += 1;
        }

        if self.yielded_count >= self.limit {
            return Ok(false);
        }

        ctx.check_interrupted()?;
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

    fn explain(&self) -> PlanNode {
        let details = match (self.offset, self.limit) {
            (0, usize::MAX) => "offset=0".to_string(),
            (0, lim) => format!("limit={}", lim),
            (off, usize::MAX) => format!("offset={}", off),
            (off, lim) => format!("offset={}, limit={}", off, lim),
        };
        PlanNode::new("Slice")
            .with_details(details)
            .with_kind(OperatorKind::Slice {
                offset: self.offset,
                limit: self.limit,
            })
            .with_child(self.child.explain())
    }
}
