pub mod all_shortest_walks;
pub mod any_walks;
pub mod automaton;
pub mod index_provider;
pub mod path_store;
pub mod restricted_bfs;
pub mod shortest_k_walks;
pub mod unfixed_composite;

use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::explain::{OperatorKind, PlanEstimate, PlanNode};
use crate::query::var::Var;

pub use all_shortest_walks::{AllShortestWalksCheck, AllShortestWalksEnum};
pub use any_walks::{AnyWalksBfsCheck, AnyWalksBfsEnum};
pub use automaton::{RpqDfa, RpqTransition};
pub use index_provider::{AllNodesIter, PathIndexProvider, PathNeighborIter, StartNodeIter};
pub use path_store::{
    BidirBridge, ChainNode, DagState, NO_EDGE, NO_NODE, NO_PATH_ID, PathArena, PathStore, PredEdge,
};
pub use restricted_bfs::{
    RESTRICT_ACYCLIC, RESTRICT_SIMPLE, RESTRICT_TRAILS, RestrictedBfsCheck, RestrictedBfsEnum,
};
pub use shortest_k_walks::{
    ShortestKGroupsWalksCheck, ShortestKGroupsWalksEnum, ShortestKWalksCheck, ShortestKWalksEnum,
};
pub use unfixed_composite::UnfixedComposite;

/// Empty path iterator emitted when an RPQ compiles to the empty language (e.g., an edge label
/// required by the path expression does not exist in the catalog). Properly assigns nulls to
/// unbound endpoint/path variables so `OPTIONAL` left outer joins remain exact.
#[derive(Debug)]
pub struct EmptyPathIter {
    unbound_node_vars: Vec<Var>,
    path_var: Option<Var>,
    description: String,
    estimate: Option<PlanEstimate>,
}

impl EmptyPathIter {
    pub fn new(
        unbound_node_vars: Vec<Var>,
        path_var: Option<Var>,
        description: String,
        estimate: Option<PlanEstimate>,
    ) -> Self {
        Self {
            unbound_node_vars,
            path_var,
            description,
            estimate,
        }
    }
}

impl BindingIdIter for EmptyPathIter {
    fn begin(&mut self, _ctx: &mut ExecutionContext) -> Result<()> {
        Ok(())
    }

    fn next(&mut self, _ctx: &mut ExecutionContext) -> Result<bool> {
        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        for v in &self.unbound_node_vars {
            ctx.binding_id.fill_zeros(v.binding_id_pos, 6);
        }
        if let Some(pv) = &self.path_var {
            ctx.binding_id.fill_zeros(pv.binding_id_pos, 4);
            ctx.binding.set(pv, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        PlanNode::new("EmptyPathIter")
            .with_details(self.description.clone())
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}
