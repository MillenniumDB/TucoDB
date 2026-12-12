use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding::Binding;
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
    saved_left: Option<Binding>,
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
            saved_left: None,
            has_left: false,
            right_matched: false,
        }
    }
}

impl BindingIter for IndexLeftOuterJoin {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.left.begin(ctx)?;
        self.saved_left = None;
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
                    if let Some(saved) = self.saved_left.take() {
                        ctx.binding = saved;
                    }
                    self.right.assign_nulls(ctx);
                    for v in &self.right_only_vars {
                        ctx.binding.set(v, Value::Null);
                    }
                    self.has_left = false;
                    return Ok(true);
                }

                if let Some(saved) = self.saved_left.take() {
                    ctx.binding = saved;
                }
                self.has_left = false;
            }

            if !self.left.next(ctx)? {
                return Ok(false);
            }

            self.saved_left = Some(ctx.binding.clone());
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
