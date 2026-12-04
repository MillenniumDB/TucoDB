use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding::Binding;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::{OperatorKind, PlanNode};
use crate::query::var::Var;

/// Entry stored inside `TopK`'s bounded max-heap.
/// Ordering is defined so that the *worst* element among the current top-K sits at the root
/// (`BinaryHeap::peek`), enabling `O(N log K)` selection with `O(K)` memory.
struct TopKEntry {
    binding: Binding,
    criteria: Vec<(Var, bool)>,
}

impl TopKEntry {
    fn cmp_desired(&self, other: &Self) -> Ordering {
        for (var, asc) in &self.criteria {
            let va = self.binding.get(var);
            let vb = other.binding.get(var);
            let ord = va.partial_cmp(vb).unwrap_or(Ordering::Equal);
            if ord != Ordering::Equal {
                return if *asc { ord } else { ord.reverse() };
            }
        }
        Ordering::Equal
    }
}

impl PartialEq for TopKEntry {
    fn eq(&self, other: &Self) -> bool {
        self.cmp_desired(other) == Ordering::Equal
    }
}

impl Eq for TopKEntry {}

impl PartialOrd for TopKEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TopKEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cmp_desired(other)
    }
}

/// Fused `ORDER BY ... LIMIT K [OFFSET O]` operator backed by a bounded max-heap of size `O + K`.
#[derive(Debug)]
pub struct TopK {
    child: Box<dyn BindingIter>,
    criteria: Vec<(Var, bool)>,
    offset: usize,
    limit: usize,
    materialized: Vec<Binding>,
    cursor: usize,
}

impl TopK {
    pub fn new(
        child: Box<dyn BindingIter>,
        criteria: Vec<(Var, bool)>,
        offset: usize,
        limit: usize,
    ) -> Self {
        Self {
            child,
            criteria,
            offset,
            limit,
            materialized: Vec::new(),
            cursor: 0,
        }
    }
}

impl BindingIter for TopK {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.begin(ctx)?;
        self.materialized.clear();
        self.cursor = 0;

        if self.limit == 0 {
            return Ok(());
        }

        let keep = self.offset.saturating_add(self.limit);
        let mut heap: BinaryHeap<TopKEntry> = BinaryHeap::with_capacity(keep.min(4096));

        while self.child.next(ctx)? {
            ctx.check_interrupted()?;
            let entry = TopKEntry {
                binding: ctx.binding.clone(),
                criteria: self.criteria.clone(),
            };
            if heap.len() < keep {
                heap.push(entry);
            } else if let Some(worst) = heap.peek()
                && entry < *worst
            {
                heap.pop();
                heap.push(entry);
            }
        }

        let mut sorted: Vec<TopKEntry> = heap.into_vec();
        sorted.sort();

        self.materialized = sorted
            .into_iter()
            .skip(self.offset)
            .take(self.limit)
            .map(|e| e.binding)
            .collect();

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
        PlanNode::new("TopK")
            .with_details(format!(
                "{} | limit={}, offset={}",
                keys.join(", "),
                self.limit,
                self.offset
            ))
            .with_kind(OperatorKind::TopK {
                offset: self.offset,
                limit: self.limit,
            })
            .with_child(self.child.explain())
    }
}
