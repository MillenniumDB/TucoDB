use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;

/// Correlated Semi-Join (`EXISTS { ... }`) or Anti-Join (`NOT EXISTS { ... }`).
///
/// For each row from `left`, probes `right` and stops after the first match (early exit),
/// restoring `left`'s binding so internal variables of `right` never leak.
#[derive(Debug)]
pub struct SemiAntiJoin {
    left: Box<dyn BindingIter>,
    right: Box<dyn BindingIter>,
    anti: bool,
}

impl SemiAntiJoin {
    pub fn semi(left: Box<dyn BindingIter>, right: Box<dyn BindingIter>) -> Self {
        Self {
            left,
            right,
            anti: false,
        }
    }

    pub fn anti(left: Box<dyn BindingIter>, right: Box<dyn BindingIter>) -> Self {
        Self {
            left,
            right,
            anti: true,
        }
    }
}

impl BindingIter for SemiAntiJoin {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.left.begin(ctx)
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        while self.left.next(ctx)? {
            ctx.check_interrupted()?;
            let saved_binding = ctx.binding.clone();
            let saved_binding_id = ctx.binding_id.clone();

            self.right.begin(ctx)?;
            let matched = self.right.next(ctx)?;

            ctx.binding = saved_binding;
            ctx.binding_id = saved_binding_id;

            if matched != self.anti {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.left.assign_nulls(ctx);
    }

    fn explain(&self) -> PlanNode {
        let name = if self.anti { "AntiJoin" } else { "SemiJoin" };
        PlanNode::new(name)
            .with_child(self.left.explain())
            .with_child(self.right.explain())
    }
}
