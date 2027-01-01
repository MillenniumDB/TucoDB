use std::collections::HashSet;

use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::{OperatorKind, PlanNode};
use crate::query::var::Var;

#[derive(Debug)]
pub struct DistinctHash {
    child: Box<dyn BindingIter>,
    projected_vars: Vec<Var>,
    projected_var_ids: Vec<usize>,
    seen: HashSet<Vec<Value>>,
}

impl DistinctHash {
    pub fn new(child: Box<dyn BindingIter>, projected_vars: Vec<Var>) -> Self {
        let projected_var_ids: Vec<usize> = projected_vars.iter().map(|v| v.id).collect();
        Self {
            child,
            projected_vars,
            projected_var_ids,
            seen: HashSet::new(),
        }
    }
}

impl BindingIter for DistinctHash {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.seen.clear();
        self.child.begin(ctx)
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            ctx.check_interrupted()?;
            if !self.child.next(ctx)? {
                return Ok(false);
            }
            let slice = ctx.binding.as_slice();
            let mut key = Vec::with_capacity(self.projected_var_ids.len());
            for &vid in &self.projected_var_ids {
                key.push(slice[vid].clone());
            }

            if self.seen.insert(key) {
                return Ok(true);
            }
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.child.assign_nulls(ctx);
    }

    fn explain(&self) -> PlanNode {
        let vars: Vec<String> = self
            .projected_vars
            .iter()
            .map(|v| format!("{}", v))
            .collect();
        PlanNode::new("DistinctHash")
            .with_details(format!("vars=[{}]", vars.join(", ")))
            .with_kind(OperatorKind::DistinctHash)
            .with_child(self.child.explain())
    }
}
