use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::var::Var;

/// Sequentially drains multiple `BindingIter` branches, mapping each branch's projected
/// variables positionally into unified output variables `out_vars`.
#[derive(Debug)]
pub struct UnionIter {
    branches: Vec<(Box<dyn BindingIter>, Vec<Var>)>,
    out_vars: Vec<Var>,
    current_idx: usize,
}

impl UnionIter {
    pub fn new(branches: Vec<(Box<dyn BindingIter>, Vec<Var>)>, out_vars: Vec<Var>) -> Self {
        Self {
            branches,
            out_vars,
            current_idx: 0,
        }
    }
}

impl BindingIter for UnionIter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.current_idx = 0;
        for v in &self.out_vars {
            ctx.binding.set(v, Value::Null);
        }
        if let Some((first, _)) = self.branches.first_mut() {
            first.begin(ctx)?;
        }
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        while self.current_idx < self.branches.len() {
            ctx.check_interrupted()?;
            let (iter, branch_vars) = &mut self.branches[self.current_idx];
            if iter.next(ctx)? {
                let vals: Vec<Value> = branch_vars
                    .iter()
                    .map(|v| ctx.binding.get(v).clone())
                    .collect();
                for (out_v, val) in self.out_vars.iter().zip(vals) {
                    ctx.binding.set(out_v, val);
                }
                return Ok(true);
            }
            self.current_idx += 1;
            for v in &self.out_vars {
                ctx.binding.set(v, Value::Null);
            }
            if let Some((next_iter, _)) = self.branches.get_mut(self.current_idx) {
                next_iter.begin(ctx)?;
            }
        }
        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        for v in &self.out_vars {
            ctx.binding.set(v, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let mut node = PlanNode::new("Union");
        for (iter, _) in &self.branches {
            node = node.with_child(iter.explain());
        }
        node
    }
}
