pub mod assign_properties;
pub mod bgp_iter;
pub mod bm25_search_scan;
pub mod correlated_apply;
pub mod describe;
pub mod distinct_hash;
pub mod empty;
pub mod expr_evaluator;
pub mod filter;
pub mod graph_scope;
pub mod group_by;
pub mod hash_join;
pub mod hybrid_search_scan;
pub mod index_nested_loop_join;
pub mod left_outer_join;
pub mod order_by;
pub mod ordered_property_scan;
pub mod procedure_rows;
pub mod profiled;
pub mod semi_anti_join;
pub mod show_indexes;
pub mod single_result;
pub mod slice;
pub mod tensor_top_k_scan;
pub mod text_search_scan;
pub mod top_k;
pub mod union;

use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::explain::PlanNode;

pub use assign_properties::AssignProperties;
pub use bgp_iter::BGPIter;
pub use bm25_search_scan::{Bm25SearchScan, ShowBm25IndexesIter};
pub use correlated_apply::CorrelatedApplyIter;
pub use describe::DescribeIter;
pub use distinct_hash::DistinctHash;
pub use empty::EmptyBindingIter;
pub use expr_evaluator::ExprEvaluator;
pub use filter::Filter;
pub use graph_scope::GraphScopeIter;
pub use group_by::{HashGroupBy, PhysicalAggregate};
pub use hash_join::{HashJoin, HashJoinKind};
pub use hybrid_search_scan::HybridSearchScan;
pub use index_nested_loop_join::IndexNestedLoopJoin;
pub use left_outer_join::IndexLeftOuterJoin;
pub use order_by::OrderBy;
pub use ordered_property_scan::OrderedPropertyScan;
pub use procedure_rows::ProcedureRows;
pub use profiled::ProfiledBindingIter;
pub use semi_anti_join::SemiAntiJoin;
pub use show_indexes::ShowIndexesIter;
pub use single_result::SingleResultBindingIter;
pub use slice::Slice;
pub use tensor_top_k_scan::TensorTopKScan;
pub use text_search_scan::{ShowTextIndexesIter, TextSearchScan};
pub use top_k::TopK;
pub use union::UnionIter;

/// Volcano-style physical iterator operating on materialized `Value` tuples
/// inside the shared `ExecutionContext::binding`.
pub trait BindingIter: std::fmt::Debug + Send {
    /// Initializes or restarts the iterator according to the current input in `ctx` (if any).
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()>;
    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool>;
    fn assign_nulls(&mut self, ctx: &mut ExecutionContext);
    /// Returns a structured description of this physical operator and its children.
    fn explain(&self) -> PlanNode;
}
