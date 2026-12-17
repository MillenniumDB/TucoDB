pub mod all_shortest_walks;
pub mod any_walks;
pub mod automaton;
pub mod index_provider;
pub mod ms_bfs;
pub mod path_store;
pub mod restricted_bfs;
pub mod shortest_k_check;
pub mod shortest_k_walks;
pub mod unfixed_composite;
pub mod visited_set;

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::explain::{OperatorKind, PlanEstimate, PlanNode};
use crate::query::var::Var;

/// Fast non-cryptographic hasher (FxHash) for internal integer/tuple keys (`u64`, `(u64, u32)`,
/// `(u64, u32, u32)`) in BFS hot loops, avoiding `std`'s SipHash overhead with zero extra crates.
#[derive(Default)]
pub(crate) struct FxHasher {
    hash: u64,
}

impl FxHasher {
    const K: u64 = 0x517cc1b727220a95;

    #[inline]
    fn add_word(&mut self, word: u64) {
        self.hash = (self.hash.rotate_left(5) ^ word).wrapping_mul(Self::K);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.hash
    }

    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        while bytes.len() >= 8 {
            let word = u64::from_ne_bytes(bytes[..8].try_into().unwrap());
            self.add_word(word);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let word = u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as u64;
            self.add_word(word);
            bytes = &bytes[4..];
        }
        for &b in bytes {
            self.add_word(b as u64);
        }
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add_word(i as u64);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add_word(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add_word(i as u64);
    }
}

pub(crate) type FxHashMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;
pub(crate) type FxHashSet<K> = HashSet<K, BuildHasherDefault<FxHasher>>;

pub use all_shortest_walks::{AllShortestWalksCheck, AllShortestWalksEnum};
pub use any_walks::{AnyWalksBfsCheck, AnyWalksBfsEnum, SingleLabelAnyWalksEnum};
pub use automaton::{RpqDfa, RpqTransition, SingleLabelClosure};
pub use index_provider::{
    AllNodesIter, PathIndexProvider, PathNeighborIter, SortedLabelCursor, StartNodeIter,
};
pub use ms_bfs::{MsBfsJoinId, MsBfsKernel, UnfixedMsBfs};
pub use path_store::{
    BidirBridge, ChainNode, DagState, NO_EDGE, NO_NODE, NO_PATH_ID, PathArena, PathStore, PredEdge,
};
pub use restricted_bfs::{
    RESTRICT_ACYCLIC, RESTRICT_SIMPLE, RESTRICT_TRAILS, RestrictedBfsCheck, RestrictedBfsEnum,
};
pub use shortest_k_check::{BidirShortestKCheck, ShortestKGroupsWalksCheck, ShortestKWalksCheck};
pub use shortest_k_walks::{ShortestKGroupsWalksEnum, ShortestKWalksEnum};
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
