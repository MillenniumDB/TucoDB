use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding::Binding;
use crate::query::executor::binding_id::BindingId;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::var::Var;

/// Pull-based Left Outer Join (`OPTIONAL { ... }`) using correlated index nested loop execution.
///
/// For each row produced by `left`:
/// - Initializes `right` with `left`'s bound variables.
/// - Yields every matching `(left, right)` combination.
/// - If `right` yields 0 matches, assigns `Value::Null` to `right_only_vars` and emits `left` once.
#[derive(Debug)]
pub struct IndexLeftOuterJoin {
    left: Box<dyn BindingIter>,
    right: Box<dyn BindingIter>,
    right_only_vars: Vec<Var>,
    /// Pre-allocated scratch buffers reused across outer rows (zero heap allocations per row).
    saved_left: Binding,
    saved_left_id: BindingId,
    has_left: bool,
    right_matched: bool,
}

impl IndexLeftOuterJoin {
    pub fn new(
        left: Box<dyn BindingIter>,
        right: Box<dyn BindingIter>,
        right_only_vars: Vec<Var>,
    ) -> Self {
        Self {
            left,
            right,
            right_only_vars,
            saved_left: Binding::new(0),
            saved_left_id: BindingId::new(0),
            has_left: false,
            right_matched: false,
        }
    }

    #[inline]
    fn save_left(&mut self, ctx: &ExecutionContext) {
        if self.saved_left.len() != ctx.binding.len() {
            self.saved_left = ctx.binding.clone();
        } else {
            self.saved_left
                .as_mut_slice()
                .clone_from_slice(ctx.binding.as_slice());
        }
        if self.saved_left_id.len() != ctx.binding_id.len() {
            self.saved_left_id = ctx.binding_id.clone();
        } else {
            self.saved_left_id
                .as_mut_slice()
                .copy_from_slice(ctx.binding_id.as_slice());
        }
    }

    #[inline]
    fn restore_left_binding(&mut self, ctx: &mut ExecutionContext) {
        std::mem::swap(&mut ctx.binding, &mut self.saved_left);
    }

    #[inline]
    fn restore_left_id(&mut self, ctx: &mut ExecutionContext) {
        std::mem::swap(&mut ctx.binding_id, &mut self.saved_left_id);
    }
}

impl BindingIter for IndexLeftOuterJoin {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.left.begin(ctx)?;
        self.saved_left.clear();
        self.has_left = false;
        self.right_matched = false;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            ctx.check_interrupted()?;

            if self.has_left {
                if self.right.next(ctx)? {
                    self.right_matched = true;
                    return Ok(true);
                }

                if !self.right_matched {
                    self.restore_left_binding(ctx);
                    self.right.assign_nulls(ctx);
                    self.restore_left_id(ctx);
                    for v in &self.right_only_vars {
                        ctx.binding.set(v, Value::Null);
                    }
                    self.has_left = false;
                    return Ok(true);
                }

                self.restore_left_binding(ctx);
                self.restore_left_id(ctx);
                self.has_left = false;
            }

            if !self.left.next(ctx)? {
                return Ok(false);
            }

            self.save_left(ctx);
            self.has_left = true;
            self.right_matched = false;
            self.right.begin(ctx)?;
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.left.assign_nulls(ctx);
        self.right.assign_nulls(ctx);
        for v in &self.right_only_vars {
            ctx.binding.set(v, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        PlanNode::new("IndexLeftOuterJoin")
            .with_child(self.left.explain())
            .with_child(self.right.explain())
    }
}
