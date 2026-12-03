pub mod assign_properties;
pub mod bgp_iter;
pub mod distinct_hash;
pub mod empty;
pub mod expr_evaluator;
pub mod filter;
pub mod index_nested_loop_join;
pub mod order_by;
pub mod single_result;
pub mod slice;

use crate::error::Result;
use crate::query::context::ExecutionContext;

pub use assign_properties::AssignProperties;
pub use bgp_iter::BGPIter;
pub use distinct_hash::DistinctHash;
pub use empty::EmptyBindingIter;
pub use expr_evaluator::ExprEvaluator;
pub use filter::Filter;
pub use index_nested_loop_join::IndexNestedLoopJoin;
pub use order_by::OrderBy;
pub use single_result::SingleResultBindingIter;
pub use slice::Slice;

/// Volcano-style physical iterator operating on materialized `Value` tuples
/// inside the shared `ExecutionContext::binding`.
pub trait BindingIter: std::fmt::Debug + Send {
    /// Initializes or restarts the iterator according to the current input in `ctx` (if any).
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()>;
    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool>;
    fn assign_nulls(&mut self, ctx: &mut ExecutionContext);
}
