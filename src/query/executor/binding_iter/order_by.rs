use std::cmp::Ordering;

use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding::Binding;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::{OperatorKind, PlanNode};
use crate::query::var::Var;

#[derive(Debug)]
pub struct OrderBy {
    child: Box<dyn BindingIter>,
    criteria: Vec<(Var, bool)>, // (Var, ascending)
    materialized: Vec<Binding>,
    cursor: usize,
}

impl OrderBy {
    pub fn new(child: Box<dyn BindingIter>, criteria: Vec<(Var, bool)>) -> Self {
        Self {
            child,
            criteria,
            materialized: Vec::new(),
            cursor: 0,
        }
    }
}

impl BindingIter for OrderBy {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.begin(ctx)?;
        self.materialized.clear();
        self.cursor = 0;

        while self.child.next(ctx)? {
            self.materialized.push(ctx.binding.clone());
        }

        self.materialized.sort_by(|a, b| {
            for (var, asc) in &self.criteria {
                let va = a.get(var);
                let vb = b.get(var);
                let ord = va.partial_cmp(vb).unwrap_or(Ordering::Equal);
                if ord != Ordering::Equal {
                    return if *asc { ord } else { ord.reverse() };
                }
            }
            Ordering::Equal
        });

        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.cursor < self.materialized.len() {
            ctx.binding = self.materialized[self.cursor].clone();
            self.cursor += 1;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.child.assign_nulls(ctx);
    }

    fn explain(&self) -> PlanNode {
        let keys: Vec<String> = self
            .criteria
            .iter()
            .map(|(v, asc)| format!("{} {}", v, if *asc { "ASC" } else { "DESC" }))
            .collect();
        PlanNode::new("OrderBy")
            .with_details(keys.join(", "))
            .with_kind(OperatorKind::OrderBy)
            .with_child(self.child.explain())
    }
}
