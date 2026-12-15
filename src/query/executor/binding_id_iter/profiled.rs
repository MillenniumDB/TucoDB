use crate::platform::time::Instant;

use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::explain::{OperatorStats, PlanNode};

/// Profiling decorator around a `BindingIdIter` used during `EXPLAIN ANALYZE`.
#[derive(Debug)]
pub struct ProfiledBindingIdIter {
    inner: Box<dyn BindingIdIter>,
    stats: OperatorStats,
}

impl ProfiledBindingIdIter {
    pub fn new(inner: Box<dyn BindingIdIter>) -> Self {
        Self {
            inner,
            stats: OperatorStats::default(),
        }
    }

    pub fn stats(&self) -> OperatorStats {
        self.stats
    }
}

impl BindingIdIter for ProfiledBindingIdIter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.stats.begin_calls += 1;
        let start = Instant::now();
        let res = self.inner.begin(ctx);
        self.stats.begin_time += start.elapsed();
        res
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        self.stats.next_calls += 1;
        let start = Instant::now();
        let res = self.inner.next(ctx);
        self.stats.next_time += start.elapsed();
        if matches!(res, Ok(true)) {
            self.stats.results += 1;
        }
        res
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.inner.assign_nulls(ctx);
    }

    fn explain(&self) -> PlanNode {
        self.inner.explain().with_stats(self.stats)
    }
}
