pub mod assign_range;
pub mod empty;
pub mod index_nested_loop_join_id;
pub mod index_scan;
pub mod leapfrog;
pub mod node_scan;
pub mod paths;
pub mod profiled;
pub mod union_id;

use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::explain::PlanNode;

pub use assign_range::{AssignRange, EqualColumn, InputVar, OutputVar, Term};
pub use empty::EmptyBindingIdIter;
pub use index_nested_loop_join_id::IndexNestedLoopJoinId;
pub use index_scan::IndexScan;
pub use leapfrog::{BptTrieIter, LeapfrogJoin, LeapfrogLevel, PrefixBinding, TrieColumn, TrieIter};
pub use node_scan::NodeScan;
pub use paths::{
    AllShortestWalksCheck, AllShortestWalksEnum, AnyWalksBfsCheck, AnyWalksBfsEnum, EmptyPathIter,
    PathIndexProvider, PathStore, RestrictedBfsCheck, RestrictedBfsEnum, RpqDfa, RpqTransition,
    ShortestKGroupsWalksCheck, ShortestKGroupsWalksEnum, ShortestKWalksCheck, ShortestKWalksEnum,
    UnfixedComposite,
};
pub use profiled::ProfiledBindingIdIter;
pub use union_id::UnionBindingIdIter;

/// Volcano-style physical iterator operating directly on raw ID byte representations
/// inside the shared `ExecutionContext::binding_id`.
pub trait BindingIdIter: std::fmt::Debug + Send {
    /// Initializes or restarts the iterator according to the current input in `ctx` (if any).
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()>;
    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool>;
    fn assign_nulls(&mut self, ctx: &mut ExecutionContext);
    /// Returns a structured description of this physical operator and its children.
    fn explain(&self) -> PlanNode;
}
