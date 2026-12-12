use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::explain::{OperatorKind, PlanEstimate, PlanNode};

/// Concatenates multiple `BindingIdIter` scans sequentially (used for cross-type numeric range
/// and equality scans spanning the Int, Double and Decimal encodings in `key_value_*`).
#[derive(Debug)]
pub struct UnionBindingIdIter {
    children: Vec<Box<dyn BindingIdIter>>,
    current_idx: usize,
    description: Option<String>,
    estimate: Option<PlanEstimate>,
    /// Operator name shown by `EXPLAIN`.
    name: &'static str,
}

impl UnionBindingIdIter {
    pub fn new(children: Vec<Box<dyn BindingIdIter>>) -> Self {
        Self {
            children,
            current_idx: 0,
            description: None,
            estimate: None,
            name: "PropertyRangeScan",
        }
    }

    pub fn with_explain(
        children: Vec<Box<dyn BindingIdIter>>,
        description: impl Into<String>,
        estimate: Option<PlanEstimate>,
    ) -> Self {
        Self {
            children,
            current_idx: 0,
            description: Some(description.into()),
            estimate,
            name: "PropertyRangeScan",
        }
    }

    /// Overrides the operator name shown by `EXPLAIN`.
    pub fn with_name(mut self, name: &'static str) -> Self {
        self.name = name;
        self
    }
}

impl BindingIdIter for UnionBindingIdIter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.current_idx = 0;
        if let Some(first) = self.children.first_mut() {
            first.begin(ctx)?;
        }
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        while self.current_idx < self.children.len() {
            ctx.check_interrupted()?;
            if self.children[self.current_idx].next(ctx)? {
                return Ok(true);
            }
            self.current_idx += 1;
            if self.current_idx < self.children.len() {
                self.children[self.current_idx].begin(ctx)?;
            }
        }
        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        for child in &mut self.children {
            child.assign_nulls(ctx);
        }
    }

    fn explain(&self) -> PlanNode {
        let mut node = PlanNode::new(self.name)
            .with_kind(OperatorKind::IndexScan)
            .with_estimate(self.estimate);
        if let Some(desc) = &self.description {
            node = node.with_details(desc.clone());
        }
        for child in &self.children {
            node = node.with_child(child.explain());
        }
        node
    }
}
